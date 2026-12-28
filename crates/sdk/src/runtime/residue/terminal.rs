use super::*;

pub(super) struct SoulDelete {
    owner: SubjectSoulOwnerV1,
    current: SubjectSoulVerifiedStoreRead,
}

impl SoulDelete {
    pub(super) fn inspect(
        store: &StorePlatform,
        target: &SubjectRef,
        soul_id: &str,
        budget: &RuntimeBudgetReport,
        plan: &mut MemoryStoreMutationPlan,
    ) -> Result<Option<Self>> {
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: target.space_id.clone(),
            subject_id: target.owner_component(),
            soul_id: soul_id.to_owned(),
        };
        let key = subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, soul_id)?;
        let current = store
            .soul_store()
            .read_verified_subject_soul(
                &owner.memory_space_id,
                soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: owner.subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::RuntimePrivate,
                },
                budget,
            )
            .map_err(|err| err.into_store_error())?;
        for (ns, value) in [
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                current.head.as_ref().map(serde_json::to_value).transpose(),
            ),
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
                current
                    .manifest
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose(),
            ),
        ] {
            plan.preconditions.push(json_precondition(
                ns,
                &key,
                value.map_err(|err| Error::config(STAGE, err.to_string()))?,
            ));
        }
        if current
            .head
            .as_ref()
            .is_none_or(|h| h.state == SubjectSoulLifecycleStateV1::Deleted)
        {
            return Ok(None);
        }
        Ok(Some(Self { owner, current }))
    }

    pub(super) fn depends_on(&self, plan: &MemoryStoreMutationPlan) -> Result<bool> {
        self.current
            .references_evidence_deletion(&plan.preconditions)
    }

    pub(super) fn count(&self, counts: &mut ResidueCounts) -> Result<()> {
        let manifest = self
            .current
            .manifest
            .as_ref()
            .ok_or_else(|| rejected("missing_soul_manifest"))?;
        counts.souls += 1;
        counts.soul_layers += manifest.entries.len() as u64;
        counts.private_garden_docs += manifest
            .entries
            .iter()
            .filter(|e| e.namespace == "private_garden")
            .count() as u64;
        Ok(())
    }

    pub(super) fn commit(
        self,
        governor: &MemoryRuntime,
        writer: &StorePlatform,
        scope: StoreEventScope,
        mut plan: MemoryStoreMutationPlan,
        mor: GovernedOperationSpec,
        request: &RetiredSubjectResidueEraseRequest,
        budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let Self { owner, current } = self;
        let snapshot = governor
            .subject_soul_snapshot_from_read(&current, SubjectSoulSdkOperation::Delete)
            .map_err(|_| rejected("invalid_soul_snapshot"))?;
        let mut confirmation = request
            .human_confirmation
            .clone()
            .ok_or_else(|| rejected("missing_confirmation"))?;
        // The external proof has already been authenticated against the logical
        // target. The lifecycle kernel verifies the corresponding bound owner.
        confirmation.target_subject_id.clone_from(&owner.subject_id);
        let request = SubjectSoulLifecycleMutationRequestV1 {
            operation_id: request.operation_id.clone(),
            target_subject_id: owner.subject_id.clone(),
            expected_state: SubjectSoulExpectedStateV1::Exact {
                generation: snapshot.head.generation,
                revision: snapshot.head.current_revision,
                lifecycle_state: snapshot.head.state,
                head_digest: snapshot.head.head_digest.clone(),
                manifest_digest: snapshot.manifest.closure_digest.clone(),
            },
            action: SubjectSoulLifecycleActionV1::Delete {
                reason_code: confirmation.reason_code.clone(),
            },
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: mor.identity.actor_subject_id().to_owned(),
                human_confirmation: confirmation,
            },
        };
        // The receipt binds the stable external request. Independently bind
        // the exact lifecycle intent and all non-Soul effects in this batch.
        let core = subject_soul_lifecycle_intent_digest_v1(&owner, &request)
            .map_err(|_| rejected("invalid_lifecycle_intent"))?;
        let (safe_events, additional_mutations): (Vec<_>, Vec<_>) =
            std::mem::take(&mut plan.mutations)
                .into_iter()
                .partition(|m| matches!(m, Mutation::AppendEvent(_)));
        let (protected, additional_preconditions): (Vec<_>, Vec<_>) =
            std::mem::take(&mut plan.preconditions)
                .into_iter()
                .partition(|p| {
                    matches!(
                        p,
                        Precondition::JsonAbsent { namespace, .. }
                            | Precondition::JsonExact { namespace, .. }
                            if is_subject_soul_protected_json_namespace(namespace)
                    )
                });
        plan.preconditions = protected;
        let tombstone = subject_soul_generation_tombstone_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            snapshot.head.generation,
        )?;
        let delete = plan_subject_soul_lifecycle_v1(
            &owner,
            &request,
            &snapshot,
            None,
            Some(&tombstone),
            governor.config.clock.now_secs(),
        )
        .map_err(|error| Error::config(STAGE, error.to_string()))?;
        let root =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
        let event = MemoryStoreEventKind::MemoryControl;
        plan.mutations.push(planned_json_put(
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            root.clone(),
            root.clone(),
            &delete.post_head,
            event.clone(),
        )?);
        plan.mutations.push(planned_json_put(
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
            root.clone(),
            root,
            &delete.post_manifest,
            event.clone(),
        )?);
        plan.preconditions.extend(
            current
                .relationship_projection_purge_preconditions(&delete.purge_manifest_addresses)
                .map_err(|e| e.into_store_error())?,
        );
        for address in delete.purge_manifest_addresses {
            let key = (address.namespace, address.physical_key);
            let prior = current
                .closure_documents
                .iter()
                .find(|(candidate, _)| *candidate == key)
                .ok_or_else(|| rejected("missing_soul_document"))?;
            plan.preconditions
                .push(json_precondition(&key.0, &key.1, Some(prior.1.clone())));
            plan.mutations.push(remove(&key.0, key.1));
        }
        let ns = SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE;
        plan.preconditions
            .push(json_precondition(ns, &tombstone, None));
        plan.mutations.push(planned_json_put(
            ns,
            tombstone.clone(),
            tombstone,
            delete
                .tombstone
                .as_ref()
                .ok_or_else(|| rejected("missing_terminal_tombstone"))?,
            event,
        )?);
        plan.mutations.extend(safe_events);
        let post = SubjectSoulStorePostImage {
            head: *delete.post_head,
            manifest: *delete.post_manifest,
            current_material: None,
            current_core: None,
            current_core_document: None,
            current_ledger: None,
            current_ledger_document: None,
        };
        let Some(MemoryMutationBusinessResult::Erasure {
            planes,
            erased,
            remaining,
            ..
        }) = mor.business_result
        else {
            return Err(rejected("missing_erasure_result"));
        };
        let mut terminal = SubjectSoulStoreMutationPlan::new(
            mor.identity,
            mor.transaction_id,
            &core,
            request.expected_state,
            post,
            crate::storage::types::WritePrivilege::Retirement,
            plan.preconditions,
            plan.mutations,
            additional_preconditions,
            additional_mutations,
            mor.committed_at_unix_secs,
        )
        .map_err(|e| e.into_store_error())?;
        terminal
            .bind_retirement_erasure_business_result(planes, erased, remaining)
            .map_err(|e| e.into_store_error())?;
        let terminal = terminal
            .with_external_receipt_intent_digest(mor.intent_digest)
            .map_err(|e| e.into_store_error())?;
        writer
            .with_scope(scope)
            .commit_subject_soul_mutation_governed(terminal, budget)
            .map_err(|e| e.into_store_error())?;
        Ok(())
    }
}
