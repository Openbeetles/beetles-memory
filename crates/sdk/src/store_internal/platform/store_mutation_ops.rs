#![allow(unused_imports)]
use super::*;

impl StorePlatform {
    #[inline(never)]
    pub(super) fn append_control_plane_scope_manifest_closure(
        &self,
        batch: &mut StoreMutationBatch,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        const CONTROL_NAMESPACES: &[&str] = &[
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        ];
        let control_mutations = batch
            .mutations
            .iter()
            .filter(|mutation| match mutation {
                StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. } => {
                    CONTROL_NAMESPACES.contains(&namespace.as_str())
                }
                _ => false,
            })
            .cloned()
            .collect::<Vec<_>>();
        if control_mutations.is_empty() {
            return Ok(());
        }
        let control_owner_id = batch.scope.memory_space_id.as_str();
        let manifest_key =
            control_plane_scope_manifest_key(&batch.scope.memory_space_id, control_owner_id)?;
        let previous_value = self
            .engine
            .get_json_value(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?;
        let previous = previous_value
            .clone()
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(value)
                    .map_err(|error| {
                        Error::config(
                            "control_plane_scope_manifest",
                            format!("existing manifest decode failed: {error}"),
                        )
                    })
            })
            .transpose()?;
        if let Some(previous) = previous.as_ref() {
            previous.validate(self.capacity.kv_max_entries)?;
            if previous.physical_key != manifest_key
                || previous.memory_space_id != batch.scope.memory_space_id
                || previous.mounted_subject_id != control_owner_id
            {
                return Err(Error::config(
                    "control_plane_scope_manifest",
                    "existing control-plane manifest differs from the transaction scope",
                ));
            }
            for entry in &previous.entries {
                let value = self
                    .engine
                    .get_json_value(&entry.namespace, &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "control_plane_scope_manifest",
                            "manifested control-plane document is missing",
                        )
                    })?;
                entry.validate_value(&value)?;
                validate_control_document_for_scope(
                    &entry.namespace,
                    &entry.key,
                    &value,
                    &batch.scope.memory_space_id,
                    control_owner_id,
                )?;
            }
        }
        let mut entries = previous
            .as_ref()
            .map(|manifest| {
                manifest
                    .entries
                    .iter()
                    .cloned()
                    .map(|entry| ((entry.namespace.clone(), entry.key.clone()), entry))
                    .collect_btree_map()
            })
            .unwrap_or_default();
        for mutation in control_mutations {
            match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } => {
                    validate_control_document_for_scope(
                        &namespace,
                        &key,
                        &value,
                        &batch.scope.memory_space_id,
                        control_owner_id,
                    )?;
                    entries.insert(
                        (namespace.clone(), key.clone()),
                        ControlPlaneScopeEntry::from_json(&namespace, &key, &value)?,
                    );
                }
                StoreMutation::DeleteJson { namespace, key, .. } => {
                    if entries.remove(&(namespace, key)).is_none() {
                        return Err(Error::config(
                            "control_plane_scope_manifest",
                            "control-plane delete is outside the exact subject manifest",
                        ));
                    }
                }
                _ => unreachable!("filtered control-plane JSON mutation"),
            }
        }
        let manifest_precondition = match previous_value {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key.clone(),
            },
        };
        super::super::merge_json_preconditions(preconditions, [manifest_precondition])?;
        let next = ControlPlaneScopeManifest::build(
            previous
                .as_ref()
                .map(|manifest| manifest.revision.saturating_add(1))
                .unwrap_or(1),
            &batch.scope.memory_space_id,
            control_owner_id,
            entries.into_values(),
            self.capacity.kv_max_entries,
        )?;
        batch.mutations.push(StoreMutation::PutJson {
            namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: manifest_key.clone(),
            value: bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                Error::config("control_plane_scope_manifest", error.to_string())
            })?,
            event_kind: MemoryStoreEventKind::MemoryMaintenance,
            plane: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            record_key: manifest_key,
        });
        Ok(())
    }

    pub fn into_arc(self) -> Arc<dyn Platform> {
        Arc::new(self)
    }

    pub(crate) fn with_runtime_event_scope(mut self, event_scope: StoreEventScope) -> Self {
        self.config.event_scope = event_scope;
        self
    }

    #[inline(never)]
    pub(crate) fn prepare_procedural_selection_authority(
        &self,
        memory_space_id: &str,
        now: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        use super::super::procedural_selection::{
            authority_key, ProceduralSelectionAuthority, NAMESPACE,
        };
        let key = authority_key(memory_space_id);
        if let Some(value) = self.engine.get_json_value(NAMESPACE, &key)? {
            let authority: ProceduralSelectionAuthority =
                bm_core::compact_runtime::json::from_value(value).map_err(|_| {
                    Error::config(
                        "procedural_selection_authority",
                        "invalid persisted authority",
                    )
                })?;
            return authority.validate(&key);
        }
        let authority = ProceduralSelectionAuthority::fresh(memory_space_id, now)?;
        let value = bm_core::compact_runtime::json::to_value(authority).map_err(|_| {
            Error::config(
                "procedural_selection_authority",
                "authority encoding failed",
            )
        })?;
        let request = StoreTransactionRequest::new(
            format!("procedural-selection-prepare:{}", current_unix_nanos()),
            vec![StoreJsonPrecondition::Absent {
                namespace: NAMESPACE.to_owned(),
                key: key.clone(),
            }],
            vec![StoreEngineMutation::PutJson {
                namespace: NAMESPACE.to_owned(),
                key: key.clone(),
                value,
            }],
            None,
        )
        .with_procedural_authority_initialization();
        let admission = self.store_transaction_admission_for_report(runtime_budget)?;
        match self
            .engine
            .commit_transaction_admitted(&request, &admission)
        {
            Ok(_) => Ok(()),
            Err(error) if error.stage() == "memory_write_transaction_precondition_failed" => {
                let winner = self
                    .engine
                    .get_json_value(NAMESPACE, &key)?
                    .ok_or_else(|| {
                        Error::config("procedural_selection_authority", "CAS winner is missing")
                    })?;
                let authority: ProceduralSelectionAuthority =
                    bm_core::compact_runtime::json::from_value(winner).map_err(|_| {
                        Error::config("procedural_selection_authority", "invalid CAS winner")
                    })?;
                authority.validate(&key)
            }
            Err(error) => Err(error),
        }
    }

    #[inline(never)]
    pub(super) fn procedural_selection_authority(
        &self,
        space: &str,
    ) -> Result<super::super::procedural_selection::ProceduralSelectionAuthority> {
        use super::super::procedural_selection::{
            authority_key, ProceduralSelectionAuthority, NAMESPACE,
        };
        let key = authority_key(space);
        let value = self
            .engine
            .get_json_value(NAMESPACE, &key)?
            .ok_or_else(|| {
                Error::config(
                    "procedural_selection_authority",
                    "authority was not prepared",
                )
            })?;
        let authority: ProceduralSelectionAuthority =
            bm_core::compact_runtime::json::from_value(value).map_err(|_| {
                Error::config(
                    "procedural_selection_authority",
                    "invalid persisted authority",
                )
            })?;
        authority.validate(&key)?;
        Ok(authority)
    }

    pub(crate) fn prepared_procedural_selection_signer(
        &self,
        space: &str,
    ) -> Result<super::super::procedural_selection::ProceduralSelectionSigner> {
        self.procedural_selection_authority(space)
            .map(super::super::procedural_selection::ProceduralSelectionSigner::from_authority)
    }

    pub(crate) fn procedural_store_incarnation(&self, space: &str) -> Result<String> {
        self.procedural_selection_authority(space)
            .map(|authority| authority.incarnation().to_owned())
    }

    pub(crate) fn verify_procedural_selection_receipt(
        &self,
        receipt: &bm_core::memory::MemoryTurnProjectionReceiptV2,
    ) -> Result<()> {
        self.procedural_selection_authority(&receipt.identity.memory_space_id)?
            .verify(receipt)
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn post_turn_learning_input_commitment(
        &self,
        space: &str,
        turn: &bm_core::memory::CanonicalTurnDelta,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<String> {
        self.procedural_selection_authority(space)?
            .learning_input_commitment(space, turn, input)
    }

    pub(super) fn procedural_transaction_dependency_json_reads(
        &self,
        batch: &StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        capacity: StoreCapacityBudget,
    ) -> Result<BTreeSet<(String, String)>> {
        use super::super::schema::{
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
        };
        let stage = "procedural_transaction_dependency_read_set";
        let relevant = |namespace: &str| {
            super::super::procedural_feedback::source_dependents::relevant(namespace)
                || matches!(
                    namespace,
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE
                        | super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                        | super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                        | super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE
                        | PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
                        | PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
                        | AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                        | AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                        | AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
                        | RUNTIME_SKILL_RECORD_NAMESPACE
                        | MEMORY_MUTATION_RECEIPT_NAMESPACE
                        | MEMORY_MUTATION_AUDIT_NAMESPACE
                        | "conversation_transcript"
                        | super::super::procedural_selection::NAMESPACE
                )
        };
        let proof =
            super::super::procedural_feedback::source_dependents::SourceDependencyReadProof::prepare(
                self,
                batch,
                preconditions,
                capacity,
            )?;
        let mut pending = Vec::new();
        for mutation in &batch.mutations {
            if let StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } = mutation
            {
                if relevant(namespace) {
                    pending.push((namespace.clone(), key.clone(), value.clone()));
                }
            }
        }
        for condition in preconditions {
            if let StoreJsonPrecondition::Exact {
                namespace,
                key,
                value,
            } = condition
            {
                if relevant(namespace) {
                    pending.push((namespace.clone(), key.clone(), value.clone()));
                }
            }
        }
        let mut reads = proof.actual_reads().cloned().collect_btree_set();
        let mut scheduled = pending
            .iter()
            .map(|(namespace, key, _)| (namespace.clone(), key.clone()))
            .collect_btree_set();
        if scheduled.union(&reads).count() > capacity.kv_max_entries {
            return Err(store_budget_error(
                "procedural dependency closure exceeds Store KV budget",
            ));
        }
        while let Some((namespace, key, value)) = pending.pop() {
            admit_store_json_document(&namespace, &key, &value, stage)?;
            // Proposed roots never grant reverse-fanout read authority. The
            // independent, verified before-image walk already supplies it.
            let node = super::super::procedural_feedback::procedural_dependency_node(
                &namespace, &value, false,
            )?;
            proof.admit_node(
                &namespace,
                &key,
                &value,
                node.subject_scope.as_ref(),
                batch,
                &node.addresses,
            )?;
            for (namespace, key) in node.addresses {
                reads.insert((namespace.clone(), key.clone()));
                if scheduled.insert((namespace.clone(), key.clone())) {
                    if scheduled.union(&reads).count() > capacity.kv_max_entries {
                        return Err(store_budget_error(
                            "procedural dependency closure exceeds Store KV budget",
                        ));
                    }
                    if let Some(value) = self.engine.get_json_value(&namespace, &key)? {
                        pending.push((namespace, key, value));
                    }
                }
            }
        }
        Ok(reads)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn export_store_snapshot(&self) -> Result<StoreSnapshot> {
        self.export_store_snapshot_with_report()
            .map(|(snapshot, _report)| snapshot)
    }

    pub fn read_json_namespace(&self, namespace: &str) -> Result<Vec<StoreSnapshotJsonDoc>> {
        ensure_json_snapshot_namespace(namespace, "store_json_namespace_read")?;
        let mut docs = Vec::new();
        for key in self.engine.list_json_keys(namespace)? {
            if let Some(value) = self.engine.get_json_value(namespace, &key)? {
                admit_store_json_document(namespace, &key, &value, "store_json_namespace_read")?;
                docs.push(StoreSnapshotJsonDoc {
                    namespace: namespace.to_string(),
                    key,
                    value,
                });
            }
        }
        Ok(docs)
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn read_owned_perception_media_blob(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.engine.get_blob(
            crate::store_internal::perception::PERCEPTION_MEDIA_NAMESPACE,
            key,
        )
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn read_procedural_application_ledgers_with_runtime_budget(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        keys: &[String],
    ) -> Result<Vec<StoreSnapshotJsonDoc>> {
        runtime_budget.validate_for_admission(current_unix_secs())?;
        let namespace = PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE;
        let stage = "procedural_application_ledger_read";
        let budget = runtime_budget.store_budget;
        if keys.len() > budget.kv_max_entries {
            return Err(store_budget_error(
                "procedural ledger keys exceed request KV budget",
            ));
        }
        let mut bytes = 0usize;
        let mut docs = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(value) = self.engine.get_json_value(namespace, key)? else {
                continue;
            };
            admit_store_json_document(namespace, key, &value, stage)?;
            let document = StoreSnapshotJsonDoc {
                namespace: namespace.to_string(),
                key: key.clone(),
                value,
            };
            let document_bytes = bm_core::compact_runtime::json::to_vec(&document)
                .map_err(|_| Error::config(stage, "procedural ledger serialization failed"))?
                .len();
            bytes = bytes
                .checked_add(document_bytes)
                .ok_or_else(|| store_budget_error("procedural ledger byte count overflow"))?;
            if bytes > budget.snapshot_max_bytes {
                return Err(store_budget_error(
                    "procedural ledger bytes exceed request snapshot budget",
                ));
            }
            docs.push(document);
        }
        Ok(docs)
    }

    pub fn read_json_docs_by_keys(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<StoreSnapshotJsonDoc>> {
        ensure_json_snapshot_namespace(namespace, "store_json_namespace_read")?;
        let addresses = keys
            .iter()
            .map(|key| (namespace.to_string(), key.clone()))
            .collect::<Vec<_>>();
        self.read_json_docs_by_addresses(&addresses)
    }

    pub fn read_json_docs_by_addresses(
        &self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreSnapshotJsonDoc>> {
        let mut seen = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|(namespace, key)| seen.insert((namespace.as_str(), key.as_str())))
            .map(|(namespace, key)| {
                admit_store_json_address(namespace, key, "store_json_known_key_read")?;
                Ok((namespace.clone(), key.clone()))
            })
            .collect::<Result<Vec<_>>>()?;
        let runtime_budget = self.current_runtime_budget(current_unix_secs());
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config(
                "store_json_known_key_read",
                "known-key read requires a fresh runtime budget report",
            ));
        }
        let result = self.engine.read_consistent_known_keys(
            &addresses,
            &[],
            false,
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget),
        )?;
        let mut docs = Vec::new();
        for read in result.json {
            if let Some(value) = read.value {
                admit_store_json_document(
                    &read.namespace,
                    &read.key,
                    &value,
                    "store_json_known_key_read",
                )?;
                docs.push(StoreSnapshotJsonDoc {
                    namespace: read.namespace,
                    key: read.key,
                    value,
                });
            }
        }
        Ok(docs)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn p8_read_json_addresses_with_receipt(
        &self,
        addresses: &[(String, String)],
    ) -> Result<(Vec<StoreSnapshotJsonDoc>, StoreReadReceipt)> {
        let mut seen = BTreeSet::new();
        let addresses = addresses
            .iter()
            .filter(|(namespace, key)| seen.insert((namespace.as_str(), key.as_str())))
            .map(|(namespace, key)| {
                admit_store_json_address(namespace, key, "p8_forget_post_image_read")?;
                Ok((namespace.clone(), key.clone()))
            })
            .collect::<Result<Vec<_>>>()?;
        let runtime_budget = self.current_runtime_budget(current_unix_secs());
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config(
                "p8_forget_post_image_read",
                "post-Forget exact-zero read requires a fresh runtime budget report",
            ));
        }
        let result = self.engine.read_consistent_known_keys(
            &addresses,
            &[],
            false,
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget),
        )?;
        let mut docs = Vec::new();
        for read in result.json {
            if let Some(value) = read.value {
                admit_store_json_document(
                    &read.namespace,
                    &read.key,
                    &value,
                    "p8_forget_post_image_read",
                )?;
                docs.push(StoreSnapshotJsonDoc {
                    namespace: read.namespace,
                    key: read.key,
                    value,
                });
            }
        }
        Ok((docs, result.receipt))
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn export_store_snapshot_with_report(
        &self,
    ) -> Result<(StoreSnapshot, StoreSnapshotExportReport)> {
        let runtime_budget = self.current_runtime_budget(current_unix_secs());
        let mut json_docs = Vec::new();
        for namespace in store_json_namespaces() {
            for key in self.engine.list_json_keys(namespace)? {
                if let Some(value) = self.engine.get_json_value(namespace, &key)? {
                    admit_store_json_document(namespace, &key, &value, "store_snapshot_export")?;
                    json_docs.push(StoreSnapshotJsonDoc {
                        namespace: namespace.to_string(),
                        key,
                        value,
                    });
                }
            }
        }
        let mut blobs = Vec::new();
        for namespace in store_blob_namespaces() {
            for key in self.engine.list_blob_keys(namespace)? {
                if let Some(value) = self.engine.get_blob(namespace, &key)? {
                    blobs.push(StoreSnapshotBlob {
                        namespace: namespace.to_string(),
                        key,
                        value,
                    });
                }
            }
        }
        let snapshot = StoreSnapshot::new(
            self.schema_manifest.clone(),
            json_docs,
            blobs,
            self.read_events()?,
        );
        validate_snapshot_import_contract(
            &snapshot,
            &runtime_budget.governed_state_budget,
            self.capacity,
        )
        .map_err(|error| Error::config("store_snapshot_export", error.to_string()))?;
        enforce_snapshot_logical_budget(self.capacity, &snapshot)
            .map_err(|error| Error::config("store_snapshot_export", error.to_string()))?;
        self.enforce_snapshot_budget(&snapshot, self.capacity.export_max_bytes, "export")?;
        let report = snapshot.export_report();
        Ok((snapshot, report))
    }

    pub(crate) fn export_memory_space_projection_with_report(
        &self,
        scope: &StoreScopedProjectionScope,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
    ) -> Result<(StoreSnapshot, StoreMemorySpaceProjectionReport)> {
        self.export_memory_space_projection_impl(scope, pinned_runtime_budget, false)
    }

    pub(crate) fn export_memory_space_projection_with_visual_media_report(
        &self,
        scope: &StoreScopedProjectionScope,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
    ) -> Result<(StoreSnapshot, StoreMemorySpaceProjectionReport)> {
        self.export_memory_space_projection_impl(scope, pinned_runtime_budget, true)
    }

    pub(super) fn export_memory_space_projection_impl(
        &self,
        scope: &StoreScopedProjectionScope,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
        include_visual_media: bool,
    ) -> Result<(StoreSnapshot, StoreMemorySpaceProjectionReport)> {
        let owned_runtime_budget;
        let runtime_budget = if let Some(runtime_budget) = pinned_runtime_budget {
            runtime_budget
        } else {
            owned_runtime_budget = self.current_runtime_budget(current_unix_secs());
            &owned_runtime_budget
        };
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let request = StoreScopedProjectionRequest {
            scope: scope.clone(),
            json_namespaces: store_memory_space_archive_json_namespaces()
                .map(str::to_string)
                .collect(),
            include_events: true,
        };
        let (projection, media_blobs) = if include_visual_media {
            let selected = self
                .engine
                .read_scoped_projection_with_visual_media(&request, operation_capacity)?;
            (selected.projection, selected.blobs)
        } else {
            (
                self.engine
                    .read_scoped_projection(&request, operation_capacity)?,
                Vec::new(),
            )
        };
        let mut omitted_private_entries = 0usize;
        let mut json_docs = Vec::with_capacity(projection.json_docs.len());
        for mut document in projection.json_docs {
            if document.namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                || crate::store_internal::engine::json_document_is_protected_owner(
                    &document.namespace,
                    &document.value,
                )?
            {
                omitted_private_entries = omitted_private_entries.saturating_add(1);
                continue;
            }
            if !include_visual_media {
                if let Some(semantic) =
                    crate::store_internal::perception::project_perception_semantic_archive_doc(
                        &document.namespace,
                        &document.key,
                        &document.value,
                    )?
                {
                    document.value = semantic;
                }
            }
            json_docs.push(document);
        }
        let events = projection
            .events
            .into_iter()
            .filter(|event| !crate::store_internal::engine::event_is_protected_owner(event))
            .collect();
        let snapshot =
            StoreSnapshot::new(self.schema_manifest.clone(), json_docs, media_blobs, events);
        crate::store_internal::perception::validate_perception_store_image(
            &BackendTransactionState {
                json: snapshot
                    .json_docs
                    .iter()
                    .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
                    .collect(),
                blobs: snapshot
                    .blobs
                    .iter()
                    .map(|blob| {
                        (
                            (blob.namespace.clone(), blob.key.clone()),
                            blob.value.clone(),
                        )
                    })
                    .collect(),
                events: Vec::new(),
            },
        )?;
        self.enforce_snapshot_budget(
            &snapshot,
            self.capacity.snapshot_max_bytes,
            "memory_space_export",
        )?;
        Ok((
            snapshot,
            StoreMemorySpaceProjectionReport {
                omitted_private_entries,
                operation_capacity,
                max_retained_long_term_revisions_per_owner: runtime_budget
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            },
        ))
    }

    pub(crate) fn replace_memory_space_projection_with_report(
        &self,
        scope: &StoreScopedProjectionScope,
        snapshot: &StoreSnapshot,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
    ) -> Result<StoreScopedProjectionReplaceReport> {
        let owned_runtime_budget;
        let runtime_budget = if let Some(runtime_budget) = pinned_runtime_budget {
            runtime_budget
        } else {
            owned_runtime_budget = self.current_runtime_budget(current_unix_secs());
            &owned_runtime_budget
        };
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        if snapshot
            .json_docs
            .iter()
            .any(|document| document.namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE)
        {
            return Err(Error::config(
                "memory_space_import",
                "typed memory-space archive must not carry transcript cursor authority",
            ));
        }
        for document in &snapshot.json_docs {
            if crate::store_internal::engine::json_document_is_protected_owner(
                &document.namespace,
                &document.value,
            )? {
                return Err(Error::config(
                    "memory_space_import",
                    "typed memory-space archive must not contain protected authoritative owner state",
                ));
            }
        }
        if snapshot
            .events
            .iter()
            .any(crate::store_internal::engine::event_is_protected_owner)
        {
            return Err(Error::config(
                "memory_space_import",
                "typed memory-space archive must not contain protected authoritative owner events",
            ));
        }
        let mut admitted_snapshot = snapshot.clone();
        if admitted_snapshot.json_docs.iter().any(|document| {
            document.namespace == CONVERSATION_RECALL_MANIFEST_NAMESPACE
                || transcript_query_namespace_is_derived(&document.namespace)
        }) {
            let keyring = Self::fresh_query_keyring(&scope.memory_space_id, current_unix_secs())?;
            admitted_snapshot.json_docs.push(StoreSnapshotJsonDoc {
                namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                key: keyring_key(&scope.memory_space_id),
                value: bm_core::compact_runtime::json::to_value(keyring)
                    .map_err(|error| Error::config("memory_space_import", error.to_string()))?,
            });
        }
        validate_snapshot_import_contract(
            &admitted_snapshot,
            &runtime_budget.governed_state_budget,
            operation_capacity,
        )?;
        validate_scoped_projection_governed_closure(&admitted_snapshot, scope)?;
        if admitted_snapshot.json_docs.iter().any(|document| {
            document.namespace
                == crate::store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
        }) {
            return Err(Error::config(
                "memory_space_import",
                "a memory archive cannot install a live visual source authorization",
            ));
        }
        let admission = self.store_transaction_admission_for_report(runtime_budget)?;
        let mut request = StoreScopedProjectionReplaceRequest {
            scope: scope.clone(),
            json_namespaces: store_memory_space_archive_json_namespaces()
                .filter(|namespace| {
                    *namespace
                        != crate::store_internal::perception::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                        && (scope.mounted_subject_id().is_some()
                            || !matches!(
                                *namespace,
                                crate::store_internal::perception::PERCEPTION_EPISODE_NAMESPACE
                                    | crate::store_internal::perception::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                            ))
                })
                .map(str::to_string)
                .collect(),
            json_docs: admitted_snapshot.json_docs,
            events: admitted_snapshot.events,
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        self.bind_scoped_source_closure(&mut request, operation_capacity, current_unix_secs())?;
        let replace = if scope.mounted_subject_id().is_some() {
            self.engine.replace_scoped_projection_with_visual_media(
                &request,
                &snapshot.blobs,
                &admission,
            )?
        } else {
            self.engine
                .replace_scoped_projection(&request, &admission)?
        };
        Ok(replace)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn import_store_snapshot(&self, snapshot: &StoreSnapshot) -> Result<()> {
        self.import_store_snapshot_with_report(snapshot)
            .map(|_report| ())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn import_store_snapshot_with_report(
        &self,
        snapshot: &StoreSnapshot,
    ) -> Result<StoreSnapshotImportReport> {
        let runtime_budget = self.current_runtime_budget(current_unix_secs());
        validate_snapshot_import_contract(
            snapshot,
            &runtime_budget.governed_state_budget,
            self.capacity,
        )?;
        enforce_snapshot_logical_budget(self.capacity, snapshot)?;
        self.enforce_snapshot_budget(snapshot, self.capacity.import_max_bytes, "import")?;
        let _transaction_guard = self.lock_transaction("store_snapshot_import")?;
        let json_namespaces = store_json_namespaces().collect::<Vec<_>>();
        let blob_namespaces = store_blob_namespaces().collect::<Vec<_>>();
        let replace_report = self.engine.replace_snapshot(
            &json_namespaces,
            &blob_namespaces,
            &snapshot.json_docs,
            &snapshot.blobs,
            &snapshot.events,
        )?;
        Ok(StoreSnapshotImportReport {
            schema_id: snapshot.schema_id.clone(),
            json_docs: snapshot.json_docs.len(),
            blobs: snapshot.blobs.len(),
            json_deleted: replace_report.json_deleted,
            blobs_deleted: replace_report.blobs_deleted,
            events_imported: replace_report.events_imported,
            events_skipped: 0,
            state_fingerprint: snapshot.state_fingerprint(),
            event_fingerprint: snapshot.event_fingerprint(),
        })
    }

    pub(super) fn json_get<T>(&self, namespace: &str, key: &str) -> Result<Option<T>>
    where
        T: DeserializeOwned,
    {
        let Some(value) = self.engine.get_json_value(namespace, key)? else {
            admit_store_json_address(namespace, key, "store_json_decode")?;
            return Ok(None);
        };
        admit_store_json_document(namespace, key, &value, "store_json_decode")?;
        bm_core::compact_runtime::json::from_value(value)
            .map(Some)
            .map_err(|error| Error::config("store_json_decode", error.to_string()))
    }

    pub(super) fn load_typed_recall_index<T: TypedRecallIndex>(
        &self,
        physical_key: &str,
    ) -> Result<(Option<T>, Option<serde_json::Value>)> {
        let value = self.engine.get_json_value(T::NAMESPACE, physical_key)?;
        let index = value
            .clone()
            .map(|value| decode_typed_recall_index::<T>(physical_key, value))
            .transpose()?;
        Ok((index, value))
    }

    pub(super) fn commit_recall_indexed_mutations(
        &self,
        operation: &str,
        scope: StoreEventScope,
        owner_mutations: Vec<StoreMutation>,
        indexes: Vec<(
            &'static str,
            String,
            serde_json::Value,
            Option<serde_json::Value>,
        )>,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_recall_indexed_mutations_with_preconditions(
            operation,
            scope,
            owner_mutations,
            indexes,
            Vec::new(),
        )
    }

    pub(super) fn commit_recall_indexed_mutations_with_preconditions(
        &self,
        operation: &str,
        scope: StoreEventScope,
        owner_mutations: Vec<StoreMutation>,
        indexes: Vec<RecallIndexMutationPlan>,
        preconditions: Vec<StoreJsonPrecondition>,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_recall_indexed_mutations_with_intake_authority(
            operation,
            scope,
            owner_mutations,
            indexes,
            RecallIntakePreconditions {
                json: preconditions,
                blobs: Vec::new(),
            },
            None,
        )
    }

    #[inline(never)]
    pub(super) fn commit_recall_indexed_mutations_with_intake_authority(
        &self,
        operation: &str,
        scope: StoreEventScope,
        mut owner_mutations: Vec<StoreMutation>,
        indexes: Vec<RecallIndexMutationPlan>,
        mut preconditions: RecallIntakePreconditions,
        intake_authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
    ) -> Result<StoreMutationBatchReport> {
        for (namespace, key, value, before) in indexes {
            preconditions.json.push(match before {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: namespace.to_string(),
                    key: key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: namespace.to_string(),
                    key: key.clone(),
                },
            });
            owner_mutations.push(StoreMutation::PutJson {
                namespace: namespace.to_string(),
                key: key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: namespace.to_string(),
                record_key: key,
            });
        }
        self.commit_governed_memory_transaction_with_intake_authority(
            StoreMutationBatch {
                transaction_id: format!("recall-index:{operation}:{}", current_unix_nanos()),
                operation: operation.to_string(),
                scope,
                mutations: owner_mutations,
            },
            StoreCommitPreconditions::new(&preconditions.json, &preconditions.blobs),
            None,
            None,
            None,
            None,
            intake_authority,
        )
    }

    pub(crate) fn plan_world_sense_set(
        &self,
        scope_id: &str,
        value: &WorldSense,
    ) -> Result<StoreOwnerMutationPlan> {
        self.plan_typed_json_owner_put("world_sense", scope_id, value)
    }

    pub(crate) fn plan_world_sense_clear(&self, scope_id: &str) -> Result<StoreOwnerMutationPlan> {
        self.plan_json_owner_delete("world_sense", scope_id)
    }

    pub(crate) fn plan_continuity_capsule_upserts(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<StoreOwnerMutationPlan> {
        let mut plan = StoreOwnerMutationPlan::default();
        let mut staged_indexes = BTreeMap::<
            String,
            (
                Option<serde_json::Value>,
                Option<ContinuityCapsuleScopeIndex>,
            ),
        >::new();
        for draft in drafts {
            let capsule_id = stable_hash_id(
                "cc",
                &(
                    draft.kind.label(),
                    draft.scope_kind.label(),
                    &draft.scope_id,
                    &draft.topic,
                ),
            );
            let capsule = ContinuityCapsule {
                capsule_id: capsule_id.clone(),
                kind: draft.kind,
                scope_kind: draft.scope_kind,
                scope_id: draft.scope_id.clone(),
                source_chat_id: draft.source_chat_id.clone(),
                source_channel: draft.source_channel.clone(),
                run_id: draft.run_id.clone(),
                topic: draft.topic.clone(),
                summary: draft.summary.clone(),
                outcome: draft.outcome.clone(),
                decisions: draft.decisions.clone(),
                next_step: draft.next_step.clone(),
                unresolved: draft.unresolved.clone(),
                artifact_refs: draft.artifact_refs.clone(),
                provenance_refs: draft.provenance_refs.clone(),
                source: draft.source,
                status: draft.status,
                supersedes: Vec::new(),
                observed_at: if draft.observed_at > 0 {
                    draft.observed_at
                } else {
                    now_secs
                },
                updated_at: now_secs,
            };
            if !capsule.is_meaningful() {
                continue;
            }
            let owner_before = self
                .engine
                .get_json_value("continuity_capsule", &capsule_id)?;
            push_exact_json_precondition(
                &mut plan.preconditions,
                "continuity_capsule",
                &capsule_id,
                owner_before.clone(),
            )?;
            let scope_kind = capsule.scope_kind.label();
            let manifest_key = ContinuityCapsuleScopeIndex::build(
                1,
                &self.config.event_scope.memory_space_id,
                scope_kind,
                &capsule.scope_id,
                std::iter::empty(),
            )?
            .physical_key;
            if !staged_indexes.contains_key(&manifest_key) {
                let before = self
                    .engine
                    .get_json_value(ContinuityCapsuleScopeIndex::NAMESPACE, &manifest_key)?;
                let current = before
                    .clone()
                    .map(|value| {
                        decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(
                            &manifest_key,
                            value,
                        )
                    })
                    .transpose()?;
                if owner_before.is_some() && current.is_none() {
                    return Err(Error::config(
                        "continuity_capsule_scope_index",
                        "capsule exists without its required scope index",
                    ));
                }
                staged_indexes.insert(manifest_key.clone(), (before, current));
            }
            let (_, current) = staged_indexes
                .get_mut(&manifest_key)
                .expect("staged continuity index exists");
            let previous_entries = current
                .as_ref()
                .map(|index| index.entries.as_slice())
                .unwrap_or(&[]);
            let value = bm_core::compact_runtime::json::to_value(&capsule).map_err(|error| {
                Error::config("continuity_capsule_scope_index", error.to_string())
            })?;
            let address = RecallIndexAddress::json(
                "continuity_capsule",
                &capsule_id,
                next_entry_revision(
                    previous_entries,
                    RecallIndexAddressKind::Json,
                    "continuity_capsule",
                    &capsule_id,
                ),
                capsule.updated_at,
                &value,
            )?;
            *current = Some(ContinuityCapsuleScopeIndex::build(
                current
                    .as_ref()
                    .map(|index| index.revision.saturating_add(1))
                    .unwrap_or(1),
                &self.config.event_scope.memory_space_id,
                scope_kind,
                &capsule.scope_id,
                replace_recall_index_address(previous_entries, address),
            )?);
            plan.mutations.push(StoreMutation::PutJson {
                namespace: "continuity_capsule".to_string(),
                key: capsule_id.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "continuity_capsule".to_string(),
                record_key: capsule_id,
            });
        }
        for (key, (before, current)) in staged_indexes {
            push_exact_json_precondition(
                &mut plan.preconditions,
                ContinuityCapsuleScopeIndex::NAMESPACE,
                &key,
                before,
            )?;
            let value = bm_core::compact_runtime::json::to_value(
                current.expect("staged index has a post-image"),
            )
            .map_err(|error| Error::config("continuity_capsule_scope_index", error.to_string()))?;
            plan.mutations.push(StoreMutation::PutJson {
                namespace: ContinuityCapsuleScopeIndex::NAMESPACE.to_string(),
                key: key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: ContinuityCapsuleScopeIndex::NAMESPACE.to_string(),
                record_key: key,
            });
        }
        Ok(plan)
    }

    pub(crate) fn plan_task_learning_upsert(
        &self,
        record: &TaskLearningRecord,
    ) -> Result<StoreOwnerMutationPlan> {
        let owner_key = record.learning_id.clone();
        let previous_value = self.engine.get_json_value("task_learning", &owner_key)?;
        let previous_record = previous_value
            .clone()
            .map(bm_core::compact_runtime::json::from_value::<TaskLearningRecord>)
            .transpose()
            .map_err(|error| Error::config("task_learning_by_chat_index", error.to_string()))?;
        let value = bm_core::compact_runtime::json::to_value(record)
            .map_err(|error| Error::config("task_learning_by_chat_index", error.to_string()))?;
        let mut plan = StoreOwnerMutationPlan::default();
        push_exact_json_precondition(
            &mut plan.preconditions,
            "task_learning",
            &owner_key,
            previous_value,
        )?;
        let mut indexes =
            BTreeMap::<String, (Option<serde_json::Value>, Option<TaskLearningByChatIndex>)>::new();
        if let Some(previous) = previous_record.as_ref().filter(|previous| {
            previous.source_channel != record.source_channel
                || previous.source_chat_id != record.source_chat_id
        }) {
            let key = TaskLearningByChatIndex::build(
                1,
                &self.config.event_scope.memory_space_id,
                &previous.source_channel,
                &previous.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let before = self
                .engine
                .get_json_value(TaskLearningByChatIndex::NAMESPACE, &key)?;
            let current = before
                .clone()
                .map(|value| decode_typed_recall_index::<TaskLearningByChatIndex>(&key, value))
                .transpose()?
                .ok_or_else(|| {
                    Error::config(
                        "task_learning_by_chat_index",
                        "task learning exists without its prior chat index",
                    )
                })?;
            let next = TaskLearningByChatIndex::build(
                current.revision.saturating_add(1),
                &self.config.event_scope.memory_space_id,
                &previous.source_channel,
                &previous.source_chat_id,
                remove_recall_index_address(
                    &current.entries,
                    RecallIndexAddressKind::Json,
                    "task_learning",
                    &owner_key,
                ),
            )?;
            indexes.insert(key, (before, Some(next)));
        }
        let new_key = TaskLearningByChatIndex::build(
            1,
            &self.config.event_scope.memory_space_id,
            &record.source_channel,
            &record.source_chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (before, current) = if let Some(staged) = indexes.remove(&new_key) {
            staged
        } else {
            let before = self
                .engine
                .get_json_value(TaskLearningByChatIndex::NAMESPACE, &new_key)?;
            let current = before
                .clone()
                .map(|value| decode_typed_recall_index::<TaskLearningByChatIndex>(&new_key, value))
                .transpose()?;
            (before, current)
        };
        if previous_record.is_some() && current.is_none() {
            return Err(Error::config(
                "task_learning_by_chat_index",
                "task learning exists without its required chat index",
            ));
        }
        let previous_entries = current
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "task_learning",
            &owner_key,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Json,
                "task_learning",
                &owner_key,
            ),
            record.observed_at,
            &value,
        )?;
        let next = TaskLearningByChatIndex::build(
            current
                .as_ref()
                .map(|index| index.revision.saturating_add(1))
                .unwrap_or(1),
            &self.config.event_scope.memory_space_id,
            &record.source_channel,
            &record.source_chat_id,
            replace_recall_index_address(previous_entries, address),
        )?;
        indexes.insert(new_key, (before, Some(next)));
        for (key, (before, next)) in indexes {
            push_exact_json_precondition(
                &mut plan.preconditions,
                TaskLearningByChatIndex::NAMESPACE,
                &key,
                before,
            )?;
            plan.mutations.push(StoreMutation::PutJson {
                namespace: TaskLearningByChatIndex::NAMESPACE.to_string(),
                key: key.clone(),
                value: bm_core::compact_runtime::json::to_value(
                    next.expect("staged task-learning index exists"),
                )
                .map_err(|error| Error::config("task_learning_by_chat_index", error.to_string()))?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: TaskLearningByChatIndex::NAMESPACE.to_string(),
                record_key: key,
            });
        }
        plan.mutations.push(StoreMutation::PutJson {
            namespace: "task_learning".to_string(),
            key: owner_key.clone(),
            value,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "task_learning".to_string(),
            record_key: owner_key,
        });
        Ok(plan)
    }

    pub(crate) fn plan_task_artifact_put(
        &self,
        record: &TaskArtifactRecord,
    ) -> Result<StoreOwnerMutationPlan> {
        self.plan_typed_json_owner_put(
            "task_artifact",
            &triple_key("", &record.artifact.run_id, &record.artifact.artifact_id),
            record,
        )
    }

    pub(crate) fn plan_task_artifact_delete(
        &self,
        run_id: &str,
        artifact_id: &str,
    ) -> Result<StoreOwnerMutationPlan> {
        self.plan_json_owner_delete("task_artifact", &triple_key("", run_id, artifact_id))
    }

    pub(crate) fn plan_runtime_skill_write(
        &self,
        name: &str,
        content: &[u8],
    ) -> Result<StoreOwnerMutationPlan> {
        let before = self.engine.get_blob("skills", name)?;
        Ok(StoreOwnerMutationPlan {
            mutations: vec![StoreMutation::PutBlob {
                namespace: "skills".to_string(),
                key: name.to_string(),
                value: content.to_vec(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "skills".to_string(),
                record_key: name.to_string(),
            }],
            preconditions: Vec::new(),
            blob_preconditions: vec![blob_precondition("skills", name, before.as_deref())],
        })
    }

    pub(crate) fn plan_runtime_skill_remove(&self, name: &str) -> Result<StoreOwnerMutationPlan> {
        let before = self.engine.get_blob("skills", name)?;
        Ok(StoreOwnerMutationPlan {
            mutations: before
                .as_ref()
                .map(|_| StoreMutation::DeleteBlob {
                    namespace: "skills".to_string(),
                    key: name.to_string(),
                    event_kind: MemoryStoreEventKind::MemoryDelete,
                    plane: "skills".to_string(),
                    record_key: name.to_string(),
                })
                .into_iter()
                .collect(),
            preconditions: Vec::new(),
            blob_preconditions: vec![blob_precondition("skills", name, before.as_deref())],
        })
    }

    pub(crate) fn plan_legacy_memory_set(
        &self,
        content: &str,
        now_secs: u64,
    ) -> Result<StoreOwnerMutationPlan> {
        self.plan_archive_blob_put("memory", "MEMORY.md", content.as_bytes(), now_secs)
    }

    pub(crate) fn plan_daily_note_write(
        &self,
        name: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<StoreOwnerMutationPlan> {
        self.plan_archive_blob_put("daily", name, content.as_bytes(), now_secs)
    }

    pub(super) fn plan_typed_json_owner_put<T: Serialize>(
        &self,
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<StoreOwnerMutationPlan> {
        let value = bm_core::compact_runtime::json::to_value(value)
            .map_err(|error| Error::config("store_owner_mutation_plan", error.to_string()))?;
        let before = self.engine.get_json_value(namespace, key)?;
        let mut preconditions = Vec::new();
        push_exact_json_precondition(&mut preconditions, namespace, key, before)?;
        Ok(StoreOwnerMutationPlan {
            mutations: vec![StoreMutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: namespace.to_string(),
                record_key: key.to_string(),
            }],
            preconditions,
            blob_preconditions: Vec::new(),
        })
    }

    #[inline(never)]
    pub(super) fn plan_json_owner_delete(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<StoreOwnerMutationPlan> {
        let before = self.engine.get_json_value(namespace, key)?;
        let mut preconditions = Vec::new();
        push_exact_json_precondition(&mut preconditions, namespace, key, before.clone())?;
        Ok(StoreOwnerMutationPlan {
            mutations: before
                .map(|_| StoreMutation::DeleteJson {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    event_kind: MemoryStoreEventKind::MemoryDelete,
                    plane: namespace.to_string(),
                    record_key: key.to_string(),
                })
                .into_iter()
                .collect(),
            preconditions,
            blob_preconditions: Vec::new(),
        })
    }

    #[inline(never)]
    pub(super) fn plan_archive_blob_put(
        &self,
        namespace: &str,
        key: &str,
        value: &[u8],
        now_secs: u64,
    ) -> Result<StoreOwnerMutationPlan> {
        let manifest_key = ArchiveRecallManifest::build(
            1,
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (previous, before) =
            self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
        let before_blob = self.engine.get_blob(namespace, key)?;
        if before_blob.is_some() && previous.is_none() {
            return Err(Error::config(
                "archive_recall_manifest",
                "archive blob exists without its required recall manifest",
            ));
        }
        let previous_entries = previous
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::blob(
            namespace,
            key,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Blob,
                namespace,
                key,
            ),
            now_secs,
            value,
        )?;
        let next = ArchiveRecallManifest::build(
            previous
                .as_ref()
                .map(|index| index.revision.saturating_add(1))
                .unwrap_or(1),
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            replace_recall_index_address(previous_entries, address),
        )?;
        let mut preconditions = Vec::new();
        push_exact_json_precondition(
            &mut preconditions,
            ArchiveRecallManifest::NAMESPACE,
            &manifest_key,
            before,
        )?;
        Ok(StoreOwnerMutationPlan {
            mutations: vec![
                StoreMutation::PutBlob {
                    namespace: namespace.to_string(),
                    key: key.to_string(),
                    value: value.to_vec(),
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: namespace.to_string(),
                    record_key: key.to_string(),
                },
                StoreMutation::PutJson {
                    namespace: ArchiveRecallManifest::NAMESPACE.to_string(),
                    key: manifest_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                        Error::config("archive_recall_manifest", error.to_string())
                    })?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: ArchiveRecallManifest::NAMESPACE.to_string(),
                    record_key: manifest_key,
                },
            ],
            preconditions,
            blob_preconditions: vec![blob_precondition(namespace, key, before_blob.as_deref())],
        })
    }

    pub(super) fn recall_scope(&self) -> StoreEventScope {
        self.config.event_scope.clone()
    }

    pub(super) fn plan_archive_index_upsert(
        &self,
        address: RecallIndexAddress,
    ) -> Result<RecallIndexMutationPlan> {
        self.plan_archive_index_upsert_for_scope(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            address,
        )
    }
}
