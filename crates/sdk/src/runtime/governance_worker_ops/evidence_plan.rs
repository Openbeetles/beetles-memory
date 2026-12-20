use super::*;

impl MemoryRuntime {
    pub(super) fn evidence_owner_plan(
        &self,
        planned_batch: &mut PlannedEvidenceDocumentMutations,
        loaded: &LoadedEvidenceDocumentScope,
        target_subject_id: &str,
        capacity: usize,
    ) -> Result<(MemoryStoreMutationPlan, String)> {
        let mut owner_mutations = std::mem::take(&mut planned_batch.owner_mutations);
        let next_manifest = GovernedEvidenceSourceClaimManifest::build(
            &self.config.memory_space_id,
            target_subject_id,
            std::mem::take(&mut planned_batch.next_bindings).into_values(),
            capacity,
        )?;
        owner_mutations.push(StoreMutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            key: next_manifest.physical_key.clone(),
            value: serde_json::to_value(&next_manifest).map_err(|error| {
                Error::config("evidence_document_write_manifest", error.to_string())
            })?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            record_key: next_manifest.physical_key,
        });
        let facet_plan = self.plan_governed_owner_facet_index_changes(
            std::mem::take(&mut planned_batch.facet_changes),
            target_subject_id,
        )?;
        let graph_plan = self.plan_evidence_document_graph_changes(
            &planned_batch.owner_changes,
            loaded.existing_manifest.as_ref(),
            target_subject_id,
        )?;
        let mut planned = MemoryStoreMutationPlan {
            mutations: owner_mutations,
            preconditions: std::mem::take(&mut planned_batch.preconditions),
            blob_preconditions: Vec::new(),
        };
        planned.mutations.extend(facet_plan.mutations);
        merge_json_preconditions(&mut planned.preconditions, facet_plan.preconditions)?;
        planned.mutations.extend(graph_plan.mutations);
        merge_json_preconditions(&mut planned.preconditions, graph_plan.preconditions)?;
        Ok((planned, next_manifest.closure_digest))
    }

    pub(in crate::runtime) fn plan_retired_evidence(
        &self,
        store: &StorePlatform,
        target: &bm_core::memory::authorization::SubjectRef,
        now: u64,
    ) -> Result<(u64, MemoryStoreMutationPlan)> {
        let target_subject_id = target.owner_component();
        let manifest_key =
            governed_evidence_source_claim_manifest_key(&target.space_id, &target_subject_id)?;
        let manifest = store
            .read_json_docs_by_keys(
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                std::slice::from_ref(&manifest_key),
            )?
            .into_iter()
            .next();
        let mut empty = MemoryStoreMutationPlan::default();
        empty.preconditions.push(json_precondition(
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            &manifest_key,
            manifest.as_ref().map(|doc| doc.value.clone()),
        ));
        let Some(raw) = manifest else {
            return Ok((0, empty));
        };
        let manifest: GovernedEvidenceSourceClaimManifest = serde_json::from_value(raw.value)
            .map_err(|e| Error::config("retired_evidence", e.to_string()))?;
        if manifest.memory_space_id != target.space_id
            || manifest.mounted_subject_id != target_subject_id
            || manifest.physical_key != manifest_key
        {
            return Err(Error::config_code(
                "retired_evidence",
                "manifest_owner_mismatch",
            ));
        }
        let mut mutations = Vec::new();
        let mut document_ids = Vec::new();
        let mut physical_keys = Vec::new();
        for binding in manifest.owner_claim_bindings {
            if binding.scope != EvidenceDocumentScope::SubjectPrivate {
                continue;
            }
            if binding.owner_incarnation != target.incarnation {
                return Err(Error::config_code(
                    "retired_evidence",
                    "incarnation_mismatch",
                ));
            }
            document_ids.push(binding.document_id.clone());
            physical_keys.push(binding.owner_physical_key);
            mutations.push(MemoryEvidenceDocumentMutation::Delete {
                owner: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                    GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        binding.document_id,
                    ),
                    binding.owner_revision,
                )?,
                scope: binding.scope,
            });
        }
        if mutations.is_empty() {
            return Ok((0, empty));
        }
        let budget = self.runtime_budget();
        let prepared = PreparedEvidenceDocumentBatch {
            owner_incarnation: target.incarnation,
            target_subject_id,
            document_ids,
            physical_keys,
            manifest_key,
        };
        let loaded =
            self.load_and_validate_evidence_document_scope(store, &budget, &prepared, &mutations)?;
        let mut changes =
            self.plan_evidence_document_mutations(&prepared, &loaded, mutations, now)?;
        let (plan, _) = self.evidence_owner_plan(
            &mut changes,
            &loaded,
            &prepared.target_subject_id,
            store.capacity().kv_max_entries,
        )?;
        Ok((changes.summary.deleted as u64, plan))
    }
}
