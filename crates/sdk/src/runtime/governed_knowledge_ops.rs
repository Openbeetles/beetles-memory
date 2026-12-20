use super::*;
pub(super) mod ownership;
use crate::store_internal::schema::{
    GovernedEvidenceOwnerClaimBinding, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};

fn read_evidence_claim_manifests_for_subjects(
    store: &StorePlatform,
    memory_space_id: &str,
    subject_ids: &[String],
) -> Result<Vec<(String, GovernedEvidenceSourceClaimManifest)>> {
    if subject_ids.is_empty() {
        return Ok(Vec::new());
    }
    let keys = subject_ids
        .iter()
        .map(|subject_id| governed_evidence_source_claim_manifest_key(memory_space_id, subject_id))
        .collect::<Result<Vec<_>>>()?;
    let docs =
        store.read_json_docs_by_keys(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, &keys)?;
    let max_entries = store.capacity().kv_max_entries;
    let mut manifests = Vec::with_capacity(docs.len());
    for doc in docs {
        let manifest = serde_json::from_value::<GovernedEvidenceSourceClaimManifest>(doc.value)
            .map_err(|error| Error::config("evidence_document_list", error.to_string()))?;
        if !subject_ids
            .iter()
            .any(|id| id == &manifest.mounted_subject_id)
        {
            return Err(Error::config(
                "evidence_document_list",
                "evidence_claim_manifest_subject_mismatch",
            ));
        }
        manifest.validate_exact(
            memory_space_id,
            &manifest.mounted_subject_id,
            manifest.owner_claim_bindings.clone(),
            max_entries,
        )?;
        manifests.push((manifest.mounted_subject_id.clone(), manifest));
    }
    Ok(manifests)
}

fn summary_from_binding(
    space: &str,
    subject_id: &str,
    binding: GovernedEvidenceOwnerClaimBinding,
) -> crate::MemoryEvidenceDocumentSummary {
    crate::MemoryEvidenceDocumentSummary {
        owner_ref: GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            binding.document_id.clone(),
        ),
        memory_space_id: space.to_string(),
        mounted_subject_id: subject_id.to_string(),
        document_id: binding.document_id,
        scope: binding.scope,
        collection_id: binding.collection_id,
        logical_document_id: binding.logical_document_id,
        part_index: binding.part_index,
        part_count: binding.part_count,
        source_kind: binding.source_kind,
        source_locator_digest: binding.source_locator_digest,
        owner_revision: binding.owner_revision,
        source_revision: binding.source_revision,
        content_digest: binding.content_digest,
        privacy: binding.privacy,
        valid_from: binding.valid_from,
        valid_until: binding.valid_until,
        updated_at: binding.updated_at,
    }
}

fn binding_valid_at(binding: &GovernedEvidenceOwnerClaimBinding, now_secs: u64) -> bool {
    binding.valid_from.is_none_or(|from| now_secs >= from)
        && binding.valid_until.is_none_or(|until| now_secs < until)
}

fn read_json_docs_chunked(
    store: &StorePlatform,
    namespace: &str,
    keys: &[String],
) -> Result<Vec<crate::StoreSnapshotJsonDoc>> {
    let mut docs = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(64) {
        docs.extend(store.read_json_docs_by_keys(namespace, chunk)?);
    }
    Ok(docs)
}

impl MemoryRuntime {
    pub fn list_evidence_documents(
        &self,
        request: crate::MemoryEvidenceDocumentListRequest,
    ) -> Result<crate::MemoryEvidenceDocumentListReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.list_evidence_documents(request)
            });
        }
        self.ensure_visible("evidence_document.list", self.capabilities.recall)?;
        if request.memory_space_id.trim() != self.config.memory_space_id {
            return Err(Error::config(
                "evidence_document_list",
                "evidence_document_memory_space_scope_mismatch",
            ));
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "evidence_document_list",
                "governed_recall_snapshot_unavailable",
            )
        })?;
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let viewer = self
            .config
            .subject_registry
            .active_ref(mounted_subject_id)?;
        let subject_ids = match request.scope {
            Some(EvidenceDocumentScope::SubjectPrivate) => vec![mounted_subject_id.to_string()],
            Some(EvidenceDocumentScope::SpaceShared) => self
                .active_system_governor_subject_id()
                .map(|id| vec![id.to_string()])
                .unwrap_or_default(),
            None => self.governed_evidence_facet_scope_ids(),
        };
        let collection_filter = request
            .collection_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let logical_filter = request
            .logical_document_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let now_secs = self.config.clock.now_secs();
        let manifests = read_evidence_claim_manifests_for_subjects(
            store,
            &self.config.memory_space_id,
            &subject_ids,
        )?;
        let mut summaries = Vec::new();
        for (subject_id, manifest) in manifests {
            for binding in manifest.owner_claim_bindings {
                if request.scope.is_some_and(|scope| binding.scope != scope) {
                    continue;
                }
                if collection_filter
                    .is_some_and(|cid| binding.collection_id.as_deref() != Some(cid))
                {
                    continue;
                }
                if logical_filter
                    .is_some_and(|lid| binding.logical_document_id.as_deref() != Some(lid))
                {
                    continue;
                }
                let visible = bm_core::memory::evidence_document_visible_to_subject(
                    binding.scope,
                    binding.privacy,
                    &subject_id,
                    binding.owner_incarnation,
                    mounted_subject_id,
                    viewer.incarnation,
                );
                if !visible {
                    continue;
                }
                if !request.include_expired && !binding_valid_at(&binding, now_secs) {
                    continue;
                }
                let logical = binding
                    .scope
                    .document_name(&subject_id, binding.owner_incarnation, &binding.document_id)?
                    .to_owned();
                let mut summary = summary_from_binding(
                    &self.config.memory_space_id,
                    if subject_id == mounted_subject_id {
                        self.subject_id()
                    } else {
                        &subject_id
                    },
                    binding,
                );
                summary.document_id = logical;
                summaries.push(summary);
            }
        }
        summaries.sort_by(|left, right| left.document_id.cmp(&right.document_id));
        let total_matched = summaries.len();
        let cursor = request
            .cursor
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(cursor) = cursor {
            summaries.retain(|item| item.document_id.as_str() > cursor);
        }
        let limit = request.limit.clamp(1, 256);
        let has_more = summaries.len() > limit;
        summaries.truncate(limit);
        let next_cursor = if has_more {
            summaries.last().map(|item| item.document_id.clone())
        } else {
            None
        };
        Ok(crate::MemoryEvidenceDocumentListReport {
            documents: summaries,
            next_cursor,
            total_matched,
            store_snapshot_consistent: true,
        })
    }

    pub fn replace_logical_evidence_document(
        &self,
        request: crate::MemoryLogicalEvidenceDocumentReplaceRequest,
    ) -> Result<crate::MemoryLogicalEvidenceDocumentReplaceReport> {
        self.replace_evidence_from_snapshot(request, None)
    }

    pub(crate) fn replace_evidence_from_snapshot(
        &self,
        request: crate::MemoryLogicalEvidenceDocumentReplaceRequest,
        local_snapshot: Option<&[crate::MemoryEvidenceDocumentSummary]>,
    ) -> Result<crate::MemoryLogicalEvidenceDocumentReplaceReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.replace_evidence_from_snapshot(request, local_snapshot)
            });
        }
        self.ensure_visible("write", self.capabilities.write)?;
        let mounted_subject_id = self
            .config
            .scoped_runtime
            .mounted_subject_id
            .trim()
            .to_string();
        let target_subject_id = match request.scope {
            EvidenceDocumentScope::SubjectPrivate => mounted_subject_id.clone(),
            EvidenceDocumentScope::SpaceShared => {
                if !self.config.space_knowledge_write_allowed {
                    return Err(Error::config(
                        "evidence_document_replace_logical",
                        "space_shared_evidence_write_denied",
                    ));
                }
                self.active_system_governor_subject_id()
                    .map(str::to_string)
                    .ok_or_else(|| {
                        Error::config(
                            "evidence_document_replace_logical",
                            "space_shared_evidence_write_denied",
                        )
                    })?
            }
        };
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "evidence_document_replace_logical",
                "governed_recall_snapshot_unavailable",
            )
        })?;
        let logical_document_id = request.logical_document_id.trim().to_string();
        if request.memory_space_id.trim() != self.config.memory_space_id
            || logical_document_id.is_empty()
            || request.logical_document_id != logical_document_id
        {
            return Err(Error::config(
                "evidence_document_replace_logical",
                "evidence_document_replace_scope_or_logical_id_invalid",
            ));
        }
        if let Some(raw_collection) = request.collection_id.as_deref() {
            let trimmed = raw_collection.trim();
            if trimmed.is_empty()
                || trimmed != raw_collection
                || trimmed.len()
                    > bm_core::memory::GovernedEvidenceDocumentDraft::MAX_COLLECTION_ID_BYTES
            {
                return Err(Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_replace_collection_id_invalid",
                ));
            }
        }
        let target_collection_id = request.collection_id.clone().or_else(|| {
            request
                .parts
                .first()
                .and_then(|part| part.collection_id.clone())
        });
        let Ok(parts_count_u16) = u16::try_from(request.parts.len()) else {
            return Err(Error::config(
                "evidence_document_replace_logical",
                "evidence_document_replace_part_count_overflow",
            ));
        };
        let budget = self.runtime_budget().evidence_document_budget;
        let mut incoming_ids = BTreeMap::new();
        let mut part_bytes = Vec::with_capacity(request.parts.len());
        let mut total_upsert_bytes = 0usize;
        for (idx, part) in request.parts.iter().enumerate() {
            let expected_index = u16::try_from(idx + 1).map_err(|_| {
                Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_replace_part_count_overflow",
                )
            })?;
            let caller_subject_matches = match request.scope {
                EvidenceDocumentScope::SubjectPrivate => {
                    part.mounted_subject_id == mounted_subject_id
                        || part.mounted_subject_id == self.subject_id()
                }
                EvidenceDocumentScope::SpaceShared => {
                    part.mounted_subject_id == mounted_subject_id
                        || part.mounted_subject_id == self.subject_id()
                        || part.mounted_subject_id == target_subject_id
                }
            };
            if part.memory_space_id != self.config.memory_space_id
                || !caller_subject_matches
                || part.scope != request.scope
                || part.collection_id != target_collection_id
                || part.logical_document_id.as_deref() != Some(logical_document_id.as_str())
                || part.part_index != Some(expected_index)
                || part.part_count != Some(parts_count_u16)
                || part.document_id.trim().is_empty()
                || part.document_id != part.document_id.trim()
                || incoming_ids
                    .insert(part.document_id.as_str(), part)
                    .is_some()
            {
                return Err(Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_replace_part_contract_invalid",
                ));
            }
            let mut normalized_part = part.clone();
            normalized_part.mounted_subject_id = target_subject_id.clone();
            normalized_part.document_id = request.scope.bind_document_id(
                &target_subject_id,
                self.config
                    .subject_registry
                    .active_ref(&target_subject_id)?
                    .incarnation,
                &part.document_id,
            )?;
            if bm_core::memory::validate_governed_evidence_document_draft(&normalized_part).is_err()
            {
                return Err(Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_replace_part_contract_invalid",
                ));
            }
            let bytes = normalized_part
                .checked_caller_controlled_persisted_bytes(0)
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_replace_logical",
                        "evidence_document_profile_byte_budget_overflow",
                    )
                })?;
            if bytes > budget.max_document_bytes
                || normalized_part.body.len() > budget.max_document_body_bytes
                || normalized_part.chunks.len() > budget.max_chunks_per_document
                || normalized_part
                    .chunks
                    .iter()
                    .any(|chunk| chunk.body.len() > budget.max_chunk_bytes)
            {
                return Err(Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_profile_document_budget_exceeded",
                ));
            }
            total_upsert_bytes = total_upsert_bytes.checked_add(bytes).ok_or_else(|| {
                Error::config(
                    "evidence_document_replace_logical",
                    "evidence_document_transaction_byte_budget_overflow",
                )
            })?;
            part_bytes.push(bytes);
        }

        let manifests = read_evidence_claim_manifests_for_subjects(
            store,
            &self.config.memory_space_id,
            std::slice::from_ref(&target_subject_id),
        )?;
        let target = self
            .config
            .subject_registry
            .active_ref(&target_subject_id)?;
        let mut manifests = manifests;
        for (_, manifest) in &mut manifests {
            manifest.owner_claim_bindings.retain(|binding| {
                binding.scope != EvidenceDocumentScope::SubjectPrivate
                    || binding.owner_incarnation == target.incarnation
            });
        }
        let mut fence = ownership::replacement_fence(
            &request,
            target_collection_id.as_deref(),
            manifests.first().map(|(_, manifest)| manifest),
            local_snapshot,
            &incoming_ids,
        )?;
        let mut deletes = Vec::new();
        for binding in manifests
            .into_iter()
            .flat_map(|(_, m)| m.owner_claim_bindings)
        {
            let name = binding.scope.document_name(
                &target_subject_id,
                binding.owner_incarnation,
                &binding.document_id,
            )?;
            if binding.scope == request.scope
                && binding.logical_document_id.as_deref() == Some(logical_document_id.as_str())
                && binding.collection_id == target_collection_id
                && !incoming_ids.contains_key(name)
            {
                deletes.push(MemoryEvidenceDocumentMutation::Delete {
                    owner: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                        GovernedMemoryOwnerRef::new(
                            GovernedMemoryOwnerPlane::EvidenceDocument,
                            binding.document_id,
                        ),
                        binding.owner_revision,
                    )?,
                    scope: request.scope,
                });
            }
        }
        if request.parts.is_empty() && deletes.is_empty() {
            return Ok(crate::MemoryLogicalEvidenceDocumentReplaceReport {
                accepted: true,
                logical_document_id,
                single_transaction_atomic: true,
                failure_stage: None,
                transactions_committed: 0,
                created: 0,
                updated: 0,
                unchanged: 0,
                deleted: 0,
                owner_refs: Vec::new(),
            });
        }

        let budget = self.runtime_budget().evidence_document_budget;
        let max_docs = budget.max_documents_per_transaction.max(1);
        let max_bytes = budget.max_total_bytes_per_transaction;
        let total_ops = request.parts.len().saturating_add(deletes.len());
        let fits_single_txn = total_ops <= max_docs && total_upsert_bytes <= max_bytes;
        let mut report = crate::MemoryLogicalEvidenceDocumentReplaceReport {
            accepted: true,
            logical_document_id,
            single_transaction_atomic: fits_single_txn,
            failure_stage: None,
            transactions_committed: 0,
            created: 0,
            updated: 0,
            unchanged: 0,
            deleted: 0,
            owner_refs: Vec::new(),
        };
        let mut apply_batch = |mutations: Vec<MemoryEvidenceDocumentMutation>| -> Result<bool> {
            if mutations.is_empty() {
                return Ok(true);
            }
            let write_report = match self.write_internal(
                MemoryWriteRequest::GovernedEvidenceDocuments { mutations },
                None,
                Some(&mut fence),
            ) {
                Ok(write) => write,
                Err(error) if report.transactions_committed > 0 => {
                    report.accepted = false;
                    report.failure_stage = Some(error.stage().to_owned());
                    return Ok(false);
                }
                Err(error) => return Err(error),
            };
            report.accepted &= write_report.accepted;
            report.transactions_committed += usize::from(write_report.transaction.is_some());
            if let Some(summary) = write_report.evidence_documents {
                report.created = report.created.saturating_add(summary.created);
                report.updated = report.updated.saturating_add(summary.updated);
                report.unchanged = report.unchanged.saturating_add(summary.unchanged);
                report.deleted = report.deleted.saturating_add(summary.deleted);
                report.owner_refs.extend(summary.owner_refs);
            }
            Ok(report.accepted)
        };

        if fits_single_txn {
            let mut mutations = Vec::with_capacity(total_ops);
            for draft in request.parts {
                mutations.push(MemoryEvidenceDocumentMutation::Upsert {
                    draft: Box::new(draft),
                });
            }
            mutations.extend(deletes);
            apply_batch(mutations)?;
            return Ok(report);
        }

        let mut chunk = Vec::new();
        let mut chunk_bytes = 0usize;
        for (draft, bytes) in request.parts.into_iter().zip(part_bytes) {
            if !chunk.is_empty()
                && (chunk.len() >= max_docs || chunk_bytes.saturating_add(bytes) > max_bytes)
            {
                if !apply_batch(std::mem::take(&mut chunk))? {
                    return Ok(report);
                }
                chunk_bytes = 0;
            }
            chunk_bytes = chunk_bytes.saturating_add(bytes);
            chunk.push(MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(draft),
            });
        }
        if !apply_batch(chunk)? {
            return Ok(report);
        }
        for delete_chunk in deletes.chunks(max_docs) {
            if !apply_batch(delete_chunk.to_vec())? {
                break;
            }
        }
        Ok(report)
    }

    pub fn reconcile_stale_evidence_dependents(
        &self,
        request: crate::MemoryEvidenceDependentReconcileRequest,
    ) -> Result<crate::MemoryEvidenceDependentReconcileReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.reconcile_stale_evidence_dependents(request)
            });
        }
        self.ensure_visible(
            "maintain.evidence_dependents",
            self.capabilities.maintenance,
        )?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "evidence_dependent_reconcile",
                "governed_recall_snapshot_unavailable",
            )
        })?;
        let scope_key = long_term_version_scope_manifest_key(
            &self.config.memory_space_id,
            &self.config.memory_space_id,
        )?;
        let Some(scope_doc) = store
            .read_json_docs_by_keys(
                LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                std::slice::from_ref(&scope_key),
            )?
            .into_iter()
            .next()
        else {
            return Ok(crate::MemoryEvidenceDependentReconcileReport {
                scanned_long_term_records: 0,
                drifted_record_ids: Vec::new(),
                marked_stale_record_ids: Vec::new(),
                remaining_drifted_count: 0,
                dry_run: request.dry_run,
            });
        };
        let scope_manifest = serde_json::from_value::<LongTermMemoryVersionScopeManifest>(
            scope_doc.value,
        )
        .map_err(|error| Error::config("evidence_dependent_reconcile", error.to_string()))?;
        let head_keys = scope_manifest
            .head_bindings
            .into_iter()
            .map(|binding| binding.head_physical_key)
            .collect::<Vec<_>>();
        let head_docs =
            read_json_docs_chunked(store, LONG_TERM_HEAD_MANIFEST_NAMESPACE, &head_keys)?;
        let mut active_material_keys = Vec::new();
        for doc in head_docs {
            let head = serde_json::from_value::<LongTermMemoryHeadManifest>(doc.value).map_err(
                |error| Error::config("evidence_dependent_reconcile", error.to_string()),
            )?;
            if head.terminal_transition_ref.is_some() {
                continue;
            }
            active_material_keys.push(long_term_version_material_key(
                &self.config.memory_space_id,
                &self.config.memory_space_id,
                &head.owner_ref,
                head.current_revision,
            )?);
        }
        let material_docs = read_json_docs_chunked(
            store,
            LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &active_material_keys,
        )?;
        let scope_ids = self.governed_evidence_facet_scope_ids();
        let manifests = read_evidence_claim_manifests_for_subjects(
            store,
            &self.config.memory_space_id,
            &scope_ids,
        )?;
        let mut bindings_by_key = BTreeMap::new();
        for (subject_id, manifest) in manifests {
            for binding in manifest.owner_claim_bindings {
                bindings_by_key.insert(
                    binding.owner_physical_key.clone(),
                    (subject_id.clone(), binding),
                );
            }
        }
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let viewer = self
            .config
            .subject_registry
            .active_ref(mounted_subject_id)?;
        let now_secs = self.config.clock.now_secs();
        let mut scanned_long_term_records = 0usize;
        let mut all_drifted_ids = Vec::new();
        for doc in material_docs {
            let material = serde_json::from_value::<LongTermMemoryVersionMaterial>(doc.value)
                .map_err(|error| {
                    Error::config("evidence_dependent_reconcile", error.to_string())
                })?;
            if self.subject_visibility_decision_for_subject(
                &material.subject_visibility,
                mounted_subject_id,
            )? != MemorySubjectVisibilityDecision::Allowed
            {
                continue;
            }
            scanned_long_term_records = scanned_long_term_records.saturating_add(1);
            if material.governed_evidence_refs.is_empty()
                || matches!(
                    material.governed_content.stale_hint,
                    bm_core::memory::LongTermMemoryStaleHint::ReviewBeforeUse
                        | bm_core::memory::LongTermMemoryStaleHint::VerifyAgainstCurrentState
                )
            {
                continue;
            }
            let mut drifted = false;
            for ev_ref in &material.governed_evidence_refs {
                if !ev_ref.is_valid()
                    || ev_ref.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
                {
                    drifted = true;
                    break;
                }
                let key = scoped_governed_evidence_document_key(
                    &self.config.memory_space_id,
                    &ev_ref.owner_ref.owner_id,
                )?;
                let Some((subject_id, binding)) = bindings_by_key.get(&key) else {
                    drifted = true;
                    break;
                };
                let visible = bm_core::memory::evidence_document_visible_to_subject(
                    binding.scope,
                    binding.privacy,
                    subject_id,
                    binding.owner_incarnation,
                    mounted_subject_id,
                    viewer.incarnation,
                );
                if binding.owner_revision != ev_ref.owner_revision
                    || !visible
                    || !binding_valid_at(binding, now_secs)
                {
                    drifted = true;
                    break;
                }
            }
            if drifted {
                all_drifted_ids.push(material.owner_ref.owner_id);
            }
        }
        all_drifted_ids.sort();
        all_drifted_ids.dedup();
        let total_drifted = all_drifted_ids.len();
        let batch_limit = request.max_records.clamp(1, 64);
        let drifted_record_ids: Vec<String> =
            all_drifted_ids.into_iter().take(batch_limit).collect();
        let reason = request
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("governed_evidence_source_drifted")
            .to_string();
        let mut marked_stale_record_ids = Vec::new();
        if !request.dry_run {
            for record_id in &drifted_record_ids {
                let report = self.mutate_long_term_memory(MemoryLongTermMutationRequest {
                    operation: bm_core::memory::MemoryLongTermMutation::MarkStale {
                        target: bm_core::memory::MemoryLongTermTarget::RecordId(record_id.clone()),
                        stale_hint: bm_core::memory::LongTermMemoryStaleHint::ReviewBeforeUse,
                    },
                    reason: reason.clone(),
                    dry_run: false,
                    mode_input: RuntimeLifecycleModeInput::default(),
                })?;
                if report.accepted {
                    marked_stale_record_ids.push(record_id.clone());
                }
            }
        }
        let remaining_drifted_count = if request.dry_run {
            total_drifted
        } else {
            total_drifted.saturating_sub(marked_stale_record_ids.len())
        };
        Ok(crate::MemoryEvidenceDependentReconcileReport {
            scanned_long_term_records,
            drifted_record_ids,
            marked_stale_record_ids,
            remaining_drifted_count,
            dry_run: request.dry_run,
        })
    }
}
