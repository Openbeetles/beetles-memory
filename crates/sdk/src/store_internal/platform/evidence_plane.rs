#![allow(unused_imports)]
use super::*;

impl StorePlatform {
    #[inline(never)]
    pub(super) fn plan_archive_index_upsert_for_scope(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        address: RecallIndexAddress,
    ) -> Result<RecallIndexMutationPlan> {
        let key = ArchiveRecallAddress::key(
            memory_space_id,
            mounted_subject_id,
            address.kind,
            &address.namespace,
            &address.key,
        )?;
        let (previous, before) = self.load_typed_recall_index::<ArchiveRecallAddress>(&key)?;
        let revision = previous.as_ref().map_or(Ok(1), |row| {
            row.revision
                .checked_add(1)
                .ok_or_else(|| Error::config("archive_recall_address", "revision exhausted"))
        })?;
        let mut address = address;
        address.revision = revision;
        let next = ArchiveRecallAddress::from_address(
            revision,
            memory_space_id,
            mounted_subject_id,
            address,
        )?;
        Ok((
            ArchiveRecallAddress::NAMESPACE,
            key,
            bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| Error::config("archive_recall_manifest", error.to_string()))?,
            before,
        ))
    }

    #[inline(never)]
    pub(super) fn plan_archive_index_remove(
        &self,
        kind: RecallIndexAddressKind,
        namespace: &str,
        owner_key: &str,
    ) -> Result<RecallIndexMutationPlan> {
        let scope = &self.config.event_scope;
        let key = ArchiveRecallAddress::key(
            &scope.memory_space_id,
            &scope.subject_id,
            kind,
            namespace,
            owner_key,
        )?;
        let (previous, before) = self.load_typed_recall_index::<ArchiveRecallAddress>(&key)?;
        let previous = previous.ok_or_else(|| {
            Error::config(
                "archive_recall_manifest",
                "owner exists without its required archive recall manifest",
            )
        })?;
        let next = previous.with_entries(
            previous
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::config("archive_recall_address", "revision exhausted"))?,
            Vec::new(),
        )?;
        Ok((
            ArchiveRecallAddress::NAMESPACE,
            key,
            bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| Error::config("archive_recall_manifest", error.to_string()))?,
            before,
        ))
    }

    pub(super) fn put_archive_json_owner<T: Serialize>(
        &self,
        operation: &str,
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        self.put_archive_json_owner_checked(operation, namespace, key, value, Vec::new())
    }

    pub(super) fn put_archive_json_owner_checked<T: Serialize>(
        &self,
        operation: &str,
        namespace: &str,
        key: &str,
        value: &T,
        checks: Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_json_owner_write")?;
        let value = bm_core::compact_runtime::json::to_value(value)
            .map_err(|error| Error::config("archive_recall_manifest", error.to_string()))?;
        let address = RecallIndexAddress::json(namespace, key, 1, current_unix_secs(), &value)?;
        let index = self.plan_archive_index_upsert(address)?;
        self.commit_recall_indexed_mutations_with_preconditions(
            operation,
            self.recall_scope(),
            vec![StoreMutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: namespace.to_string(),
                record_key: key.to_string(),
            }],
            vec![index],
            checks,
        )?;
        Ok(())
    }

    #[inline(never)]
    pub(super) fn delete_archive_json_owner(
        &self,
        operation: &str,
        namespace: &str,
        key: &str,
    ) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_json_owner_delete")?;
        if self.engine.get_json_value(namespace, key)?.is_none() {
            return Ok(());
        }
        let index = self.plan_archive_index_remove(RecallIndexAddressKind::Json, namespace, key)?;
        self.commit_recall_indexed_mutations(
            operation,
            self.recall_scope(),
            vec![StoreMutation::DeleteJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: namespace.to_string(),
                record_key: key.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }

    pub(super) fn put_archive_blob_owner(
        &self,
        operation: &str,
        namespace: &str,
        key: &str,
        value: &[u8],
    ) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_blob_owner_write")?;
        let address = RecallIndexAddress::blob(namespace, key, 1, current_unix_secs(), value)?;
        let index = self.plan_archive_index_upsert(address)?;
        self.commit_recall_indexed_mutations(
            operation,
            self.recall_scope(),
            vec![StoreMutation::PutBlob {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value: value.to_vec(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: namespace.to_string(),
                record_key: key.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }

    pub(super) fn append_conversation_derived_ref_recall_index_closure(
        &self,
        batch: &mut StoreMutationBatch,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        canonical_updated_at: u64,
    ) -> Result<BTreeSet<String>> {
        let mut bound_aux = BTreeSet::new();
        let mut groups = BTreeMap::<
            (String, String, String, String, String),
            Vec<(String, serde_json::Value, bool)>,
        >::new();
        for mutation in &batch.mutations {
            let StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } = mutation
            else {
                continue;
            };
            if namespace != "conversation_transcript_derived_ref" {
                continue;
            }
            let derived =
                bm_core::compact_runtime::json::from_value::<DerivedMemoryRef>(value.clone())
                    .map_err(|error| {
                        Error::config("conversation_recall_manifest", error.to_string())
                    })?;
            let subject_id = exact_derived_owner_subject(&derived)?.to_owned();
            if derived.source.memory_space_id != batch.scope.memory_space_id
                || subject_id != batch.scope.subject_id
            {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "derived memory ref owner does not match the transaction scope",
                ));
            }
            let bound = (derived.source.channel_id != batch.scope.channel
                || batch.scope.conversation_id.as_deref()
                    != Some(derived.source.conversation_id.as_str()))
                && private_fact_link_in_batch(batch, preconditions, &derived, key)?;
            groups
                .entry((
                    derived.source.memory_space_id,
                    derived.source.channel_id,
                    derived.source.conversation_id,
                    derived.source.turn_id,
                    subject_id,
                ))
                .or_default()
                .push((key.clone(), value.clone(), bound));
        }

        for ((memory_space_id, channel_id, conversation_id, turn_id, source_subject), owners) in
            groups
        {
            let conversation_key =
                ConversationKey::new(memory_space_id, channel_id, conversation_id)?;
            let manifest_key = ConversationTranscriptAuxManifest::build(
                1,
                &conversation_key.memory_space_id,
                &source_subject,
                &conversation_key.channel_id,
                &conversation_key.conversation_id,
                &turn_id,
                std::iter::empty(),
            )?
            .physical_key;
            let existing_position = batch.mutations.iter().position(|mutation| {
                matches!(mutation,
                    StoreMutation::PutJson { namespace, key, .. }
                        if namespace == ConversationTranscriptAuxManifest::NAMESPACE
                            && key == &manifest_key)
            });

            let (before, revision, mut entries) = if let Some(position) = existing_position {
                let StoreMutation::PutJson { value, .. } = &batch.mutations[position] else {
                    unreachable!("matched conversation recall manifest put")
                };
                let pending = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                    &manifest_key,
                    value.clone(),
                )?;
                (None, pending.revision, pending.entries)
            } else {
                let (previous, before) = self
                    .load_typed_recall_index::<ConversationTranscriptAuxManifest>(&manifest_key)?;
                let revision = previous
                    .as_ref()
                    .map(|index| index.revision.saturating_add(1))
                    .unwrap_or(1);
                let entries = previous
                    .as_ref()
                    .map(|index| index.entries.clone())
                    .unwrap_or_default();
                (before, revision, entries)
            };

            // Only an SDK-generated extension of the exact turn's CAS-protected
            // before-image may cross a conversation boundary. Never authorize
            // pre-supplied indexes, attributes or unrelated owners on that turn.
            if existing_position.is_none() && owners.iter().all(|(_, _, bound)| *bound) {
                bound_aux.insert(manifest_key.clone());
            }
            for (owner_key, value, _) in owners {
                let address = RecallIndexAddress::json(
                    "conversation_transcript_derived_ref",
                    &owner_key,
                    next_entry_revision(
                        &entries,
                        RecallIndexAddressKind::Json,
                        "conversation_transcript_derived_ref",
                        &owner_key,
                    ),
                    canonical_updated_at,
                    &value,
                )?;
                entries = replace_recall_index_address(&entries, address);
            }
            let next = ConversationTranscriptAuxManifest::build(
                revision,
                &conversation_key.memory_space_id,
                &source_subject,
                &conversation_key.channel_id,
                &conversation_key.conversation_id,
                &turn_id,
                entries,
            )?;
            let next_value = bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| Error::config("conversation_transcript_aux", error.to_string()))?;
            if let Some(position) = existing_position {
                let StoreMutation::PutJson { value, .. } = &mut batch.mutations[position] else {
                    unreachable!("matched conversation recall manifest put")
                };
                *value = next_value;
            } else {
                preconditions.push(match before {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                        key: manifest_key.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                        key: manifest_key.clone(),
                    },
                });
                batch.mutations.push(StoreMutation::PutJson {
                    namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                    key: manifest_key.clone(),
                    value: next_value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                    record_key: manifest_key,
                });
            }
        }
        Ok(bound_aux)
    }

    pub(super) fn load_conversation_recall_manifest(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<(
        String,
        Option<ConversationRecallManifest>,
        Option<serde_json::Value>,
    )> {
        let physical_key = Self::conversation_head_physical_key(key, mounted_subject_id)?;
        let value = self
            .engine
            .get_json_value(ConversationRecallManifest::NAMESPACE, &physical_key)?;
        let manifest = value
            .clone()
            .map(|value| {
                decode_typed_recall_index::<ConversationRecallManifest>(&physical_key, value)
            })
            .transpose()?;
        Ok((physical_key, manifest, value))
    }

    pub(super) fn conversation_head_physical_key(
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<String> {
        Ok(ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key)
    }

    pub(super) fn validate_conversation_manifest_subject(
        &self,
        manifest: &ConversationRecallManifest,
        mounted_subject_id: &str,
    ) -> Result<()> {
        if manifest.mounted_subject_id != mounted_subject_id {
            return Err(Error::config(
                "conversation_recall_manifest",
                "conversation manifest subject differs from the requested owner",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    pub(super) fn plan_conversation_head(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        previous: Option<&ConversationRecallManifest>,
        before: Option<serde_json::Value>,
        turn_count: u64,
        last_sequence: u64,
    ) -> Result<RecallIndexMutationPlan> {
        let next = ConversationRecallManifest::build(
            previous
                .map(|manifest| manifest.revision.saturating_add(1))
                .unwrap_or(1),
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            turn_count,
            last_sequence,
        )?;
        let physical_key = next.physical_key.clone();
        Ok((
            ConversationRecallManifest::NAMESPACE,
            physical_key,
            bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                Error::config("conversation_recall_manifest", error.to_string())
            })?,
            before,
        ))
    }

    pub(super) fn conversation_page_id(page_id: u64) -> String {
        format!("{page_id:020}")
    }

    #[inline(never)]
    pub(super) fn load_conversation_transcript_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        page_id: u64,
    ) -> Result<(
        String,
        Option<ConversationTranscriptPageIndex>,
        Option<serde_json::Value>,
    )> {
        let physical_key = super::transcript_page::storage_key(key, mounted_subject_id, page_id)?;
        let (page, value) =
            self.load_typed_recall_index::<ConversationTranscriptPageIndex>(&physical_key)?;
        Ok((physical_key, page, value))
    }

    #[inline(never)]
    pub(super) fn plan_conversation_transcript_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        page_id: u64,
        previous: Option<&ConversationTranscriptPageIndex>,
        before: Option<serde_json::Value>,
        entries: Vec<RecallIndexAddress>,
    ) -> Result<RecallIndexMutationPlan> {
        let page_id = Self::conversation_page_id(page_id);
        let next = ConversationTranscriptPageIndex::build(
            previous
                .map(|page| page.revision.saturating_add(1))
                .unwrap_or(1),
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            &page_id,
            entries,
        )?;
        Ok((
            ConversationTranscriptPageIndex::NAMESPACE,
            next.physical_key.clone(),
            bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                Error::config("conversation_transcript_page", error.to_string())
            })?,
            before,
        ))
    }

    pub(super) fn load_conversation_transcript_aux(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<(
        String,
        Option<ConversationTranscriptAuxManifest>,
        Option<serde_json::Value>,
    )> {
        let physical_key = ConversationTranscriptAuxManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            turn_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (manifest, value) =
            self.load_typed_recall_index::<ConversationTranscriptAuxManifest>(&physical_key)?;
        Ok((physical_key, manifest, value))
    }

    pub(super) fn plan_conversation_transcript_aux(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
        previous: Option<&ConversationTranscriptAuxManifest>,
        before: Option<serde_json::Value>,
        entries: Vec<RecallIndexAddress>,
    ) -> Result<RecallIndexMutationPlan> {
        let next = ConversationTranscriptAuxManifest::build(
            previous
                .map(|manifest| manifest.revision.saturating_add(1))
                .unwrap_or(1),
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            turn_id,
            entries,
        )?;
        Ok((
            ConversationTranscriptAuxManifest::NAMESPACE,
            next.physical_key.clone(),
            bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| Error::config("conversation_transcript_aux", error.to_string()))?,
            before,
        ))
    }

    pub(super) fn conversation_page_for_sequence(sequence: u64) -> Result<u64> {
        if sequence == 0 {
            return Err(Error::config(
                "conversation_transcript_page",
                "turn sequence must be greater than zero",
            ));
        }
        let page_size = u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE).map_err(|_| {
            Error::config(
                "conversation_transcript_page",
                "page size does not fit the sequence domain",
            )
        })?;
        Ok(sequence.saturating_sub(1) / page_size)
    }

    pub(super) fn load_validated_conversation_page_records(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        head: &ConversationRecallManifest,
        page_id: u64,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let mut records = Vec::new();
        super::transcript_page::visit(
            head,
            key,
            mounted_subject_id,
            page_id,
            |namespace, address| self.engine.get_json_value(namespace, address),
            |record| records.push(record),
        )?;
        records.compact_sort_by(|left, right| left.sequence.cmp(&right.sequence));
        Ok(records)
    }

    pub(super) fn json_put<T>(&self, namespace: &str, key: &str, value: &T) -> Result<()>
    where
        T: Serialize,
    {
        self.json_put_with_event_kind(namespace, key, value, MemoryStoreEventKind::MemoryWrite)
    }

    pub(super) fn json_put_with_event_kind<T>(
        &self,
        namespace: &str,
        key: &str,
        value: &T,
        event_kind: MemoryStoreEventKind,
    ) -> Result<()>
    where
        T: Serialize,
    {
        self.json_put_with_event_kind_and_record_key(namespace, key, key, value, event_kind)
    }

    pub(super) fn json_put_with_event_kind_and_record_key<T>(
        &self,
        namespace: &str,
        key: &str,
        record_key: &str,
        value: &T,
        event_kind: MemoryStoreEventKind,
    ) -> Result<()>
    where
        T: Serialize,
    {
        let value = bm_core::compact_runtime::json::to_value(value)
            .map_err(|error| Error::config("store_json_encode", error.to_string()))?;
        let content_hash = stable_hash_json(&value)?;
        let event = self.build_memory_event(event_kind, namespace, record_key, content_hash);
        let admission = self.current_store_transaction_admission()?;
        self.engine
            .put_json_value_and_event(namespace, key, value, event, &admission)
    }

    pub(super) fn json_delete(&self, namespace: &str, key: &str) -> Result<bool> {
        self.json_delete_with_event_kind(namespace, key, MemoryStoreEventKind::MemoryDelete)
    }

    pub(super) fn json_delete_with_event_kind(
        &self,
        namespace: &str,
        key: &str,
        event_kind: MemoryStoreEventKind,
    ) -> Result<bool> {
        self.json_delete_with_event_kind_and_record_key(namespace, key, key, event_kind)
    }

    pub(super) fn json_delete_with_event_kind_and_record_key(
        &self,
        namespace: &str,
        key: &str,
        record_key: &str,
        event_kind: MemoryStoreEventKind,
    ) -> Result<bool> {
        let _transaction_guard = self.lock_transaction("store_json_delete")?;
        enforce_logical_key_budget(self.capacity, namespace, key, "store_json_delete")?;
        let event_template = self.build_memory_event_template(event_kind, namespace, record_key);
        let admission = self.current_store_transaction_admission()?;
        self.engine.delete_json_value_and_materialize_event(
            namespace,
            key,
            event_template,
            &admission,
        )
    }

    pub(super) fn json_list<T>(&self, namespace: &str, limit: usize) -> Result<Vec<T>>
    where
        T: DeserializeOwned,
    {
        let mut values = Vec::new();
        for key in self.engine.list_json_keys(namespace)? {
            if limit > 0 && values.len() >= limit {
                break;
            }
            if let Some(value) = self.json_get(namespace, &key)? {
                values.push(value);
            }
        }
        Ok(values)
    }

    pub(super) fn blob_put(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        let content_hash = stable_hash_hex(value);
        let event = self.build_memory_event(
            MemoryStoreEventKind::MemoryWrite,
            namespace,
            key,
            content_hash,
        );
        let admission = self.current_store_transaction_admission()?;
        self.engine
            .put_blob_and_event(namespace, key, value, event, &admission)
    }

    pub(super) fn blob_delete(&self, namespace: &str, key: &str) -> Result<bool> {
        let _transaction_guard = self.lock_transaction("store_blob_delete")?;
        enforce_logical_key_budget(self.capacity, namespace, key, "store_blob_delete")?;
        let event_template =
            self.build_memory_event_template(MemoryStoreEventKind::MemoryDelete, namespace, key);
        let admission = self.current_store_transaction_admission()?;
        self.engine
            .delete_blob_and_materialize_event(namespace, key, event_template, &admission)
    }

    pub(super) fn build_memory_event(
        &self,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
        content_hash: String,
    ) -> MemoryStoreEvent {
        MemoryStoreEvent::new(
            next_event_id(),
            kind,
            self.config.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(plane)
        .with_record_key(record_key)
        .with_content_hash(content_hash)
    }

    pub(super) fn build_memory_event_template(
        &self,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
    ) -> ConditionalDeleteEventTemplate {
        StoreEngineMutation::conditional_delete_event_template(
            next_event_id(),
            kind,
            self.config.event_scope.clone(),
            current_unix_secs(),
        )
        .with_plane(plane)
        .with_record_key(record_key)
    }

    pub(crate) fn current_store_transaction_admission(&self) -> Result<StoreTransactionAdmission> {
        let runtime_budget = self.current_runtime_budget(current_unix_secs());
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "store transaction requires a fresh runtime budget report",
            ));
        }
        self.store_transaction_admission_for_report(&runtime_budget)
    }

    pub(super) fn store_transaction_admission_for_report(
        &self,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<StoreTransactionAdmission> {
        let now_secs = current_unix_secs();
        runtime_budget.validate_for_admission(now_secs)?;
        let owner_report = crate::RuntimeBudgetLease::active_report(&self.runtime_budget_authority)
            .unwrap_or_else(|| self.runtime_budget_authority.current_report(now_secs));
        if owner_report.report_id != runtime_budget.report_id {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "runtime budget report was not issued by the current store authority boundary",
            ));
        }
        let mut admission = StoreTransactionAdmission::from_validated_runtime_budget(
            runtime_budget,
            Arc::clone(&self.runtime_budget_authority),
            self.engine.admission_authority(),
        );
        admission
            .subject_authority
            .clone_from(&self.subject_authority);
        Ok(admission)
    }

    pub(super) fn build_batch_event(
        &self,
        batch: &StoreMutationBatch,
        transaction_timestamp: u64,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
        content_hash: String,
    ) -> MemoryStoreEvent {
        self.build_batch_event_in_scope(
            StoreBatchEventContext {
                batch,
                event_scope: batch.scope.clone(),
                transaction_timestamp,
                kind,
                plane,
                record_key,
            },
            content_hash,
        )
    }

    pub(super) fn build_batch_event_in_scope(
        &self,
        context: StoreBatchEventContext<'_>,
        content_hash: String,
    ) -> MemoryStoreEvent {
        MemoryStoreEvent::new(
            next_event_id(),
            context.kind,
            context.event_scope,
            context.transaction_timestamp,
        )
        .with_plane(context.plane)
        .with_record_key(context.record_key)
        .with_content_hash(content_hash)
        .with_payload("transaction_id", context.batch.transaction_id.as_str())
        .with_payload("operation", context.batch.operation.as_str())
    }

    pub(super) fn build_batch_event_template(
        &self,
        batch: &StoreMutationBatch,
        transaction_timestamp: u64,
        kind: MemoryStoreEventKind,
        plane: &str,
        record_key: &str,
    ) -> ConditionalDeleteEventTemplate {
        self.build_batch_event_template_in_scope(StoreBatchEventContext {
            batch,
            event_scope: batch.scope.clone(),
            transaction_timestamp,
            kind,
            plane,
            record_key,
        })
    }

    pub(super) fn build_batch_event_template_in_scope(
        &self,
        context: StoreBatchEventContext<'_>,
    ) -> ConditionalDeleteEventTemplate {
        StoreEngineMutation::conditional_delete_event_template(
            next_event_id(),
            context.kind,
            context.event_scope,
            context.transaction_timestamp,
        )
        .with_plane(context.plane)
        .with_record_key(context.record_key)
        .with_payload("transaction_id", context.batch.transaction_id.as_str())
        .with_payload("operation", context.batch.operation.as_str())
    }

    pub(super) fn append_validated_event(&self, event: MemoryStoreEvent) -> Result<()> {
        let _transaction_guard = self.lock_transaction("store_event_log")?;
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&self.runtime_budget_authority))?;
        lease.execute(&self.runtime_budget_authority, || {
            let admission = self.store_transaction_admission_for_report(lease.report())?;
            let request = StoreTransactionRequest::new(
                format!("{}:event-only", event.event_id),
                Vec::new(),
                vec![StoreEngineMutation::AppendEvent {
                    event: Box::new(event),
                }],
                None,
            );
            self.engine
                .commit_transaction_admitted(&request, &admission)
                .map(|_| ())
        })
    }

    pub(super) fn enforce_snapshot_budget(
        &self,
        snapshot: &StoreSnapshot,
        max_bytes: usize,
        operation: &'static str,
    ) -> Result<()> {
        let bytes = crate::store_internal::transaction::serialized_len(snapshot)?;
        if bytes > max_bytes {
            return Err(store_budget_error(format!(
                "{operation} snapshot bytes {} exceed {}",
                bytes, max_bytes
            )));
        }
        Ok(())
    }
}

pub(super) fn mutation_operation_transaction_id(
    identity: &MemoryMutationOperationIdentity,
    intent_digest: &str,
) -> String {
    canonical_mutation_operation_digest(
        b"memory_mutation_transaction_id_v1",
        &[identity.storage_key().as_bytes(), intent_digest.as_bytes()],
    )
}

pub(super) fn canonical_mutation_operation_digest(domain: &[u8], fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain.len().to_be_bytes());
    hasher.update(domain);
    for field in fields {
        hasher.update(field.len().to_be_bytes());
        hasher.update(field);
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(super) fn append_mutation_operation_records(
    batch: &mut StoreMutationBatch,
    preconditions: &mut Vec<StoreJsonPrecondition>,
    operation: Option<&StoreMutationOperationPlan>,
    transaction_timestamp: u64,
) -> Result<()> {
    let protected_mutation_present = batch.mutations.iter().any(|mutation| {
        matches!(mutation,
            StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. }
                if matches!(namespace.as_str(), MEMORY_MUTATION_RECEIPT_NAMESPACE | MEMORY_MUTATION_AUDIT_NAMESPACE))
    });
    let Some(operation) = operation else {
        if protected_mutation_present {
            return Err(Error::config(
                "memory_mutation_operation_authority",
                "only the Store operation-aware commit may create mutation receipt records",
            ));
        }
        return Ok(());
    };
    if protected_mutation_present {
        return Err(Error::config(
            "memory_mutation_operation_authority",
            "callers must not provide mutation receipt or audit records",
        ));
    }
    if operation.committed_at_unix_secs != transaction_timestamp
        || batch.transaction_id != operation.transaction_id
        || batch.scope.memory_space_id != operation.identity.memory_space_id()
        || batch.scope.subject_id != operation.identity.mounted_subject_id()
    {
        return Err(Error::invalid_input(
            "memory_mutation_operation_scope",
            "operation plan does not match the final governed batch authority",
        ));
    }
    let encoded_effect_plan = bm_core::compact_runtime::json::to_vec(&(
        &batch.transaction_id,
        &batch.operation,
        &batch.scope,
        &batch.mutations,
    ))
    .map_err(|error| Error::config("memory_mutation_effect_plan_digest", error.to_string()))?;
    let effect_plan_digest = canonical_mutation_operation_digest(
        b"memory_mutation_effect_plan_v1",
        &[&encoded_effect_plan],
    );
    let key = operation.identity.storage_key();
    let audit = MemoryMutationAuditRecord::new(
        operation.identity.clone(),
        &operation.intent_digest,
        &effect_plan_digest,
        &operation.transaction_id,
        operation.effect,
        usize::try_from(operation.changed_count).map_err(|_| {
            Error::invalid_input(
                "memory_mutation_operation_plan",
                "changed_count cannot be represented by this process",
            )
        })?,
        &operation.actor_subject_id,
        operation.committed_at_unix_secs,
    )?;
    let receipt = MemoryMutationReceipt::new(
        operation.identity.clone(),
        &operation.intent_digest,
        &effect_plan_digest,
        &operation.transaction_id,
        operation.effect,
        usize::try_from(operation.changed_count).map_err(|_| {
            Error::invalid_input(
                "memory_mutation_operation_plan",
                "changed_count cannot be represented by this process",
            )
        })?,
        operation.committed_at_unix_secs,
    )?;
    preconditions.push(StoreJsonPrecondition::Absent {
        namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
        key: key.clone(),
    });
    preconditions.push(StoreJsonPrecondition::Absent {
        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
        key: key.clone(),
    });
    batch.mutations.push(StoreMutation::PutJson {
        namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
        key: key.clone(),
        value: bm_core::compact_runtime::json::to_value(audit)
            .map_err(|error| Error::config("memory_mutation_audit_encode", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryControl,
        plane: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
        record_key: key.clone(),
    });
    batch.mutations.push(StoreMutation::PutJson {
        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
        key: key.clone(),
        value: bm_core::compact_runtime::json::to_value(receipt)
            .map_err(|error| Error::config("memory_mutation_receipt_encode", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryControl,
        plane: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
        record_key: key,
    });
    Ok(())
}

pub(super) fn validate_mutation_operation_closure(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
    operation: Option<&StoreMutationOperationPlan>,
) -> Result<()> {
    let receipt_values = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    let audit_values = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == MEMORY_MUTATION_AUDIT_NAMESPACE => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    let Some(operation) = operation else {
        if receipt_values.is_empty() && audit_values.is_empty() {
            return Ok(());
        }
        return Err(Error::config(
            "memory_mutation_operation_authority",
            "mutation receipt records require Store operation authority",
        ));
    };
    if receipt_values.len() != 1 || audit_values.len() != 1 {
        return Err(Error::config(
            "memory_mutation_operation_closure",
            "one operation transaction requires exactly one receipt and one audit",
        ));
    }
    let receipt = bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>(
        (*receipt_values[0]).clone(),
    )
    .map_err(|error| Error::config("memory_mutation_operation_closure", error.to_string()))?;
    let audit = bm_core::compact_runtime::json::from_value::<MemoryMutationAuditRecord>(
        (*audit_values[0]).clone(),
    )
    .map_err(|error| Error::config("memory_mutation_operation_closure", error.to_string()))?;
    let key = operation.identity.storage_key();
    let absent = |namespace: &str| {
        preconditions.iter().any(|precondition| {
            matches!(precondition,
                StoreJsonPrecondition::Absent { namespace: actual_namespace, key: actual_key }
                    if actual_namespace == namespace && actual_key == &key)
        })
    };
    if !absent(MEMORY_MUTATION_RECEIPT_NAMESPACE)
        || !absent(MEMORY_MUTATION_AUDIT_NAMESPACE)
        || receipt.identity != operation.identity
        || receipt.intent_digest != operation.intent_digest
        || receipt.transaction_id != operation.transaction_id
        || receipt.effect != operation.effect
        || receipt.changed_count != operation.changed_count
        || receipt.audit_record_id != key
        || audit.actor_subject_id != operation.actor_subject_id
    {
        return Err(Error::config(
            "memory_mutation_operation_closure",
            "mutation receipt and authoritative audit are not an exact operation binding",
        ));
    }
    receipt
        .validate_pair_with_audit(&audit)
        .map_err(|error| Error::config("memory_mutation_operation_closure", error.to_string()))?;
    Ok(())
}

pub(super) fn validate_protected_json_mutation_preconditions(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
    operation_authorized: bool,
) -> Result<()> {
    const PROTECTED_NAMESPACES: &[&str] = &[
        super::compaction::CHECKPOINT,
        super::compaction::GOVERNANCE,
        crate::store_internal::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE,
        crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        MEMORY_FACET_INDEX_NAMESPACE,
        MEMORY_FACET_POSTING_NAMESPACE,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
        "memory_graph_manifests",
        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
        RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
        bm_core::memory::POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        bm_core::memory::POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        MEMORY_MUTATION_AUDIT_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        crate::store_internal::schema::RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        crate::store_internal::schema::RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        crate::store_internal::schema::RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
    ];
    let mut by_address = BTreeMap::<(&str, &str), &StoreJsonPrecondition>::new();
    for precondition in preconditions {
        let Some(address) = precondition.exact_address() else {
            continue;
        };
        if let Some(existing) = by_address.insert(address, precondition) {
            if existing != precondition {
                return Err(Error::config(
                    "memory_write_transaction_precondition_conflict",
                    format!(
                        "conflicting JSON preconditions for namespace {}, key {}",
                        address.0, address.1
                    ),
                ));
            }
        }
    }
    for mutation in &batch.mutations {
        let (namespace, key) = match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. } => (namespace, key),
            _ => continue,
        };
        if PROTECTED_NAMESPACES.contains(&namespace.as_str())
            && !by_address.contains_key(&(namespace.as_str(), key.as_str()))
        {
            return Err(Error::config(
                "memory_write_transaction_precondition_missing",
                format!(
                    "protected JSON mutation requires a read-set precondition for namespace {namespace}, key {key}"
                ),
            ));
        }
    }
    validate_subject_soul_mutation_root_preconditions(batch, preconditions, operation_authorized)
}

pub(super) fn validate_subject_soul_mutation_root_preconditions(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
    operation_authorized: bool,
) -> Result<()> {
    use crate::store_internal::schema::{
        is_relationship_source_protected_json_namespace, is_subject_soul_protected_json_namespace,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };

    let json_mutations = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. } => {
                Some((namespace.as_str(), key.as_str()))
            }
            _ => None,
        });
    let addresses = json_mutations.collect::<Vec<_>>();
    let soul_mutated = addresses
        .iter()
        .any(|(namespace, _)| is_subject_soul_protected_json_namespace(namespace));
    if soul_mutated {
        if !operation_authorized {
            return Err(Error::config(
                "memory_write_transaction_subject_soul_authority_missing",
                "subject Soul protected namespace requires typed lifecycle closure authority",
            ));
        }
        let head_keys = addresses
            .iter()
            .filter_map(|(namespace, key)| {
                (*namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE).then_some(*key)
            })
            .collect_btree_set();
        let manifest_keys = addresses
            .iter()
            .filter_map(|(namespace, key)| {
                (*namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE).then_some(*key)
            })
            .collect_btree_set();
        if head_keys.len() != 1 || head_keys != manifest_keys {
            return Err(Error::config(
                "memory_write_transaction_subject_soul_closure_missing",
                "subject Soul protected namespace requires one exact lifecycle head and matching scope manifest mutation",
            ));
        }
    }

    let relationship_mutated = addresses
        .iter()
        .any(|(namespace, _)| is_relationship_source_protected_json_namespace(namespace));
    if relationship_mutated {
        if !operation_authorized {
            return Err(Error::config(
                "memory_write_transaction_relationship_source_authority_missing",
                "relationship source protected namespace requires typed operation authority",
            ));
        }
        let source_mutated = addresses
            .iter()
            .any(|(namespace, _)| *namespace == RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE);
        let manifest_mutated = addresses
            .iter()
            .any(|(namespace, _)| *namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE);
        if !source_mutated || !manifest_mutated {
            return Err(Error::config(
                "memory_write_transaction_relationship_source_closure_missing",
                "relationship source mutation requires its exact protected root and scope manifest",
            ));
        }
    }

    let root_mode = |namespace: &str, key: &str| {
        preconditions
            .iter()
            .find_map(|precondition| match precondition {
                StoreJsonPrecondition::Absent {
                    namespace: candidate_namespace,
                    key: candidate_key,
                } if candidate_namespace == namespace && candidate_key == key => Some(false),
                StoreJsonPrecondition::Exact {
                    namespace: candidate_namespace,
                    key: candidate_key,
                    ..
                } if candidate_namespace == namespace && candidate_key == key => Some(true),
                _ => None,
            })
    };
    for key in addresses.iter().filter_map(|(namespace, key)| {
        (*namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE).then_some(*key)
    }) {
        if root_mode(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, key)
            != root_mode(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, key)
        {
            return Err(Error::config(
                "memory_write_transaction_subject_soul_root_cas_mismatch",
                "lifecycle head and scope manifest require paired Absent or Exact CAS",
            ));
        }
    }

    for mutation in &batch.mutations {
        let (projection_key, projection_value) = match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace
                == crate::store_internal::schema::SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE =>
            {
                (key, value)
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace
                    == crate::store_internal::schema::SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE =>
            {
                let Some(StoreJsonPrecondition::Exact { value, .. }) = preconditions.iter().find(
                    |precondition| match precondition {
                        StoreJsonPrecondition::Exact {
                            namespace: candidate_namespace,
                            key: candidate_key,
                            ..
                        } => candidate_namespace == namespace && candidate_key == key,
                        _ => false,
                    },
                ) else {
                    return Err(Error::config(
                        "memory_write_transaction_relationship_projection_four_cas_missing",
                        "relationship projection delete requires its exact prior value",
                    ));
                };
                (key, value)
            }
            _ => continue,
        };
        let projection = bm_core::compact_runtime::json::from_value::<
            SubjectSoulRelationshipProjectionV1,
        >(projection_value.clone())
        .map_err(|error| {
            Error::config(
                "memory_write_transaction_relationship_projection_four_cas_invalid",
                error.to_string(),
            )
        })?;
        let soul_root_key = crate::store_internal::schema::subject_soul_scope_key(
            &projection.memory_space_id,
            &projection.subject_id,
            &projection.soul_id,
        )?;
        let relationship_manifest_key =
            crate::store_internal::schema::relationship_source_scope_key(
                &projection.memory_space_id,
                &projection.relationship_id,
            )?;
        let find_cas = |namespace: &str, key: &str| {
            preconditions
                .iter()
                .find(|precondition| precondition.exact_address() == Some((namespace, key)))
        };
        let soul_is_exact = [
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        ]
        .iter()
        .all(|namespace| {
            matches!(
                find_cas(namespace, &soul_root_key),
                Some(StoreJsonPrecondition::Exact { .. })
            )
        });
        let relationship_is_cas_bound = match find_cas(
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
            &relationship_manifest_key,
        ) {
            Some(StoreJsonPrecondition::Exact { value, .. }) => {
                let prior_manifest = bm_core::compact_runtime::json::from_value::<
                    bm_core::memory::RelationshipSourceScopeManifestV1,
                >(value.clone())
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_relationship_projection_four_cas_invalid",
                        error.to_string(),
                    )
                })?;
                let prior_source_key =
                    crate::store_internal::schema::relationship_source_revision_key(
                        &projection.memory_space_id,
                        &projection.relationship_id,
                        prior_manifest.current_revision,
                    )?;
                matches!(
                    find_cas(
                        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
                        &prior_source_key
                    ),
                    Some(StoreJsonPrecondition::Exact { .. })
                )
            }
            Some(StoreJsonPrecondition::Absent { .. }) => {
                let post_source_key =
                    crate::store_internal::schema::relationship_source_revision_key(
                        &projection.memory_space_id,
                        &projection.relationship_id,
                        projection.relationship_source_revision,
                    )?;
                matches!(
                    find_cas(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, &post_source_key),
                    Some(StoreJsonPrecondition::Absent { .. })
                )
            }
            _ => false,
        };
        if !soul_is_exact || !relationship_is_cas_bound {
            return Err(Error::config(
                "memory_write_transaction_relationship_projection_four_cas_missing",
                format!(
                    "relationship projection {projection_key} requires exact Soul head/manifest plus exact-current or pristine-absent relationship source/manifest four-CAS"
                ),
            ));
        }
    }

    let precondition_addresses = preconditions
        .iter()
        .filter_map(StoreJsonPrecondition::exact_address)
        .collect_btree_set();
    for (namespace, key) in addresses {
        if (is_subject_soul_protected_json_namespace(namespace)
            || is_relationship_source_protected_json_namespace(namespace))
            && !precondition_addresses.contains(&(namespace, key))
        {
            return Err(Error::config(
                "memory_write_transaction_typed_precondition_missing",
                format!("protected owner mutation requires Absent or Exact precondition for {namespace}:{key}"),
            ));
        }
    }
    Ok(())
}

/// A fact revision can add new message evidence in an older conversation.
/// Require the exact current source before-image as well as the new revision.
fn private_fact_link_in_batch(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
    derived: &DerivedMemoryRef,
    physical_key: &str,
) -> Result<bool> {
    let prefix = match derived.plane {
        DerivedMemoryPlane::LongTerm => "long_term:",
        DerivedMemoryPlane::SharedFact => "shared_fact:",
        _ => return Ok(false),
    };
    let Some(id) = derived.store_key.strip_prefix(prefix) else {
        return Ok(false);
    };
    let source = &derived.source;
    let conversation = ConversationKey::new(
        &source.memory_space_id,
        &source.channel_id,
        &source.conversation_id,
    )?;
    let subject = &batch.scope.subject_id;
    if transcript_derived_ref_storage_key(&conversation, subject, derived)? != physical_key {
        return Ok(false);
    }
    let key = transcript_turn_storage_key(&conversation, subject, &source.turn_id);
    let Some(value) = preconditions.iter().find_map(|pre| match pre {
        StoreJsonPrecondition::Exact {
            namespace,
            key: actual,
            value,
        } if namespace == "conversation_transcript" && actual == &key => Some(value),
        _ => None,
    }) else {
        return Ok(false);
    };
    let turn: TranscriptTurnRecord = bm_core::compact_runtime::json::from_value(value.clone())
        .map_err(|error| Error::config("conversation_recall_manifest", error.to_string()))?;
    for mutation in &batch.mutations {
        let StoreMutation::PutJson {
            namespace,
            value,
            record_key,
            ..
        } = mutation
        else {
            continue;
        };
        if namespace != crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
            || record_key != id
        {
            continue;
        }
        let material: LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
                Error::config("conversation_recall_manifest", error.to_string())
            })?;
        if material.owner_ref.owner_id == id
            && material.memory_space_id == batch.scope.memory_space_id
            && material
                .governed_content
                .transcript_sources
                .contains(source)
            && material
                .subject_visibility
                .private_scope()
                .is_some_and(|private| source.is_available_for_fact(&turn, Some(private)))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
