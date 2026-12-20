//! Bind the topology once, before any owner-keyed read or write. The SDK keeps
//! public registration names for external calls. A derived topology cannot be
//! used to initialize a store or to replace the live root.
use bm_core::memory::{SubjectRegistry, SubjectRelationshipGraph, SubjectScopedRuntime};

#[derive(Clone)]
pub(crate) struct MountNames {
    pub(crate) registry: SubjectRegistry,
    pub(crate) runtime: SubjectScopedRuntime,
    pub(crate) graph: SubjectRelationshipGraph,
}

impl MountNames {
    pub(crate) fn bind(
        registry: &mut SubjectRegistry,
        runtime: &mut SubjectScopedRuntime,
        graph: &mut SubjectRelationshipGraph,
    ) -> bm_core::Result<Option<Box<Self>>> {
        if registry.subjects.iter().all(|row| row.incarnation == 1) {
            return Ok(None);
        }
        let names = Box::new(Self {
            registry: registry.clone(),
            runtime: runtime.clone(),
            graph: graph.clone(),
        });
        registry.bind_storage_owners(runtime, graph)?;
        Ok(Some(names))
    }
}

impl MountNames {
    pub(crate) fn bind_turn(
        &self,
        bound: &SubjectScopedRuntime,
        turn: &mut bm_core::memory::CanonicalTurnDelta,
    ) {
        let bind = |value: &mut String| {
            if value == &self.runtime.mounted_subject_id {
                value.clone_from(&bound.mounted_subject_id);
            }
        };
        bind(&mut turn.subject);
        if let Some(actor) = &mut turn.actor {
            if let Some(id) = &mut actor.subject_id {
                bind(id);
            }
            if let Some(id) = &mut actor.mounted_subject_id {
                bind(id);
            }
            if let Some(id) = &mut actor.actor_subject_id {
                if *id == self.runtime.actor_subject_id {
                    id.clone_from(&bound.actor_subject_id);
                }
            }
        }
    }
}

impl MountNames {
    fn bind_fact_scope(
        &self,
        rt: &crate::MemoryRuntime,
        scope: &mut bm_core::memory::PrivateFactScope,
    ) -> bm_core::Result<()> {
        use bm_core::memory::PrivateFactScope;
        let bound =
            PrivateFactScope::resolve(&rt.config().subject_registry, &rt.config().scoped_runtime)?;
        // A scope from a read report is already bound. Never relabel it by name.
        if scope == &bound {
            return Ok(());
        }
        if *scope != PrivateFactScope::resolve(&self.registry, &self.runtime)? {
            return Err(bm_core::Error::config_code(
                "long_term_entry_plan",
                "private_partition_mismatch",
            ));
        }
        *scope = bound;
        Ok(())
    }

    fn bind_audience(
        &self,
        rt: &crate::MemoryRuntime,
        policy: &mut bm_core::memory::MemorySubjectVisibilityPolicy,
    ) -> bm_core::Result<()> {
        use bm_core::memory::MemorySubjectVisibilityPolicy::*;
        policy.validate_canonical()?;
        match policy {
            Private(scope) => self.bind_fact_scope(rt, scope)?,
            OnlySubjects(ids) => {
                for id in ids.iter_mut() {
                    *id = self.registry.active_ref(id)?.owner_component();
                }
                ids.sort_unstable();
            }
            HiddenFromSubjects(ids) => {
                if ids.iter().any(|id| self.registry.subject(id).is_none()) {
                    return Err(bm_core::Error::config_code(
                        "long_term_subject_visibility",
                        "unknown_subject",
                    ));
                }
            }
            AllSubjects => {}
        }
        Ok(())
    }

    pub(crate) fn bind_write(
        &self,
        rt: &crate::MemoryRuntime,
        request: &mut crate::MemoryWriteRequest,
    ) -> bm_core::Result<()> {
        use crate::MemoryWriteRequest::*;
        match request {
            LongTermExtraction { extraction } => {
                for draft in &mut extraction.upserts {
                    self.bind_audience(rt, &mut draft.subject_visibility)?;
                }
                for slot in &mut extraction.deletes {
                    if let Some(scope) = &mut slot.scope {
                        self.bind_fact_scope(rt, scope)?;
                    }
                }
            }
            Candidates { candidates } => {
                for candidate in candidates {
                    if let Some(policy) = &mut candidate.long_term_subject_visibility {
                        self.bind_audience(rt, policy)?;
                    }
                }
            }
            GovernedEvidenceDocuments { .. } => {}
        }
        Ok(())
    }

    pub(crate) fn bind_control(
        &self,
        rt: &crate::MemoryRuntime,
        operation: &mut crate::MemoryLongTermMutation,
    ) -> bm_core::Result<()> {
        use crate::MemoryLongTermMutation::*;
        match operation {
            ChangeScope {
                subject_visibility, ..
            } => self.bind_audience(rt, subject_visibility),
            Correct { replacement, .. } | Supersede { replacement, .. } => {
                self.bind_audience(rt, &mut replacement.subject_visibility)
            }
            _ => Ok(()),
        }
    }
}

impl crate::MemoryRuntime {
    /// Only translate the exact public mount. A foreign id must still fail the
    /// ordinary target check, and an old expectation must still match the head.
    pub(crate) fn bind_soul_target(&self, target: &mut String) {
        if target == self.subject_id() {
            target.clone_from(&self.config().scoped_runtime.mounted_subject_id);
        }
    }

    pub(crate) fn bind_lifecycle_target(
        &self,
        request: &mut bm_core::memory::SubjectSoulLifecycleMutationRequestV1,
    ) {
        use bm_core::memory::SubjectSoulLifecycleAuthorityV1;
        if let SubjectSoulLifecycleAuthorityV1::Destructive {
            human_confirmation, ..
        } = &mut request.authority
        {
            if human_confirmation.target_subject_id != request.target_subject_id {
                return;
            }
            self.bind_soul_target(&mut human_confirmation.target_subject_id);
        }
        self.bind_soul_target(&mut request.target_subject_id);
    }

    pub(crate) fn mounted_operation_identity(
        &self,
        operation_id: impl Into<String>,
        mounted: &str,
        actor: &str,
        kind: bm_core::memory::MemoryMutationOperationKind,
    ) -> bm_core::Result<bm_core::memory::MemoryMutationOperationIdentity> {
        let registry = &self.config().subject_registry;
        bm_core::memory::MemoryMutationOperationIdentity::for_subjects(
            operation_id,
            &registry.active_ref(mounted)?,
            &registry.active_ref(actor)?,
            kind,
        )
    }
}
