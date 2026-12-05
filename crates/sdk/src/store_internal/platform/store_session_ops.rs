#![allow(unused_imports)]
use super::*;

impl StorePlatform {
    pub fn open(config: StoreBackendConfig) -> Result<Self> {
        StorePlatformPreparation::prepare(config, None)?
            .open()
            .map(|(platform, _report)| platform)
    }

    pub fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        probe: Arc<dyn RuntimeResourceProbe>,
    ) -> Result<Self> {
        StorePlatformPreparation::prepare(config, Some(probe))?
            .open()
            .map(|(platform, _report)| platform)
    }

    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn engine_for_test(&self) -> Arc<dyn StoreEngine> {
        self.engine.clone()
    }

    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn with_engine_for_test(&self, engine: Arc<dyn StoreEngine>) -> Self {
        let mut platform = self.clone();
        platform.engine = engine;
        platform
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn tamper_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
        value: serde_json::Value,
    ) -> Result<()> {
        self.engine.put_json_value(namespace, key, value)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn delete_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<()> {
        self.engine.delete_json_value(namespace, key).map(|_| ())
    }

    pub(crate) fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
        self.engine.list_json_keys(namespace)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn read_json_namespace_unchecked_for_nonproduction_harness(
        &self,
        namespace: &str,
    ) -> Result<Vec<StoreSnapshotJsonDoc>> {
        let mut docs = Vec::new();
        for key in self.engine.list_json_keys(namespace)? {
            if let Some(value) = self.engine.get_json_value(namespace, &key)? {
                docs.push(StoreSnapshotJsonDoc {
                    namespace: namespace.to_string(),
                    key,
                    value,
                });
            }
        }
        Ok(docs)
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    #[allow(dead_code)] // SDK unit/replay internals may supply an attested firmware observation.
    pub(crate) fn open_with_nonproduction_probe(
        config: StoreBackendConfig,
        probe: Arc<dyn RuntimeResourceProbe>,
    ) -> Result<Self> {
        StorePlatformPreparation::prepare(config, Some(probe))?
            .open()
            .map(|(platform, _report)| platform)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn prepare_for_nonproduction_harness(
        config: StoreBackendConfig,
    ) -> Result<StorePlatformPreparation> {
        StorePlatformPreparation::prepare(config, None)
    }

    pub fn memory_space_long_term_memory_read_store(
        &self,
        memory_space_id: &str,
    ) -> Result<Arc<dyn bm_core::memory::LongTermMemoryReadStore>> {
        let memory_space_id = memory_space_id.trim().to_string();
        scoped_long_term_memory_storage_prefix(&memory_space_id)?;
        long_term_version_scope_manifest_key(&memory_space_id, &memory_space_id)?;
        Ok(Arc::new(ScopedLongTermMemoryStore {
            platform: self.clone(),
            factual_owner_id: memory_space_id.clone(),
            memory_space_id,
        }))
    }

    pub fn memory_space_long_term_memory_control_read_store(
        &self,
        memory_space_id: &str,
    ) -> Result<Arc<dyn LongTermMemoryControlReadStore>> {
        scoped_long_term_control_storage_prefix(
            memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
        )?;
        Ok(Arc::new(ScopedLongTermMemoryControlReadStore {
            platform: self.clone(),
            memory_space_id: memory_space_id.trim().to_string(),
            control_owner_id: memory_space_id.trim().to_string(),
        }))
    }

    pub fn plan_continuity_snapshot_import_mutations(
        &self,
        plan: &ContinuitySnapshotImportPlan,
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        if let Some(write) = plan.writes.summary.as_ref() {
            let observed =
                write
                    .observed
                    .as_ref()
                    .map(|(summary, message_count)| SessionSummaryRecord {
                        summary: summary.clone(),
                        message_count: *message_count,
                    });
            push_continuity_snapshot_json_write(
                &mut mutations,
                &mut preconditions,
                "session_summary",
                &write.chat_id,
                observed.as_ref(),
                &SessionSummaryRecord {
                    summary: write.summary.clone(),
                    message_count: write.message_count,
                },
            )?;
        }
        macro_rules! push_write {
            ($field:ident, $namespace:literal) => {
                if let Some(write) = plan.writes.$field.as_ref() {
                    push_continuity_snapshot_json_write(
                        &mut mutations,
                        &mut preconditions,
                        $namespace,
                        &write.key,
                        write.observed.as_ref(),
                        &write.next,
                    )?;
                }
            };
        }
        push_write!(self_model, "self_model");
        push_write!(self_authored_core, "self_authored_core");
        push_write!(core_revision_ledger, "core_revision_ledger");
        push_write!(self_continuity, "self_continuity");
        push_write!(relationship_constitution, "relationship_constitution");
        push_write!(relationship_portfolio, "relationship_portfolio");
        push_write!(execution_state, "execution_state");
        Ok((mutations, preconditions))
    }

    pub(super) fn open_prepared_at(
        preparation: StorePlatformPreparation,
        capacity: StoreCapacityBudget,
        now_secs: u64,
    ) -> Result<(Self, StoreOpenReport)> {
        preparation.consume()?;
        let current_report = preparation
            .runtime_budget_authority
            .current_report(now_secs);
        if current_report.resource_snapshot.stale
            || current_report.resource_snapshot.is_expired(now_secs)
            || current_report.report_id != preparation.report_id
            || current_report.report_id != preparation.runtime_budget.report_id
            || current_report.resource_snapshot.source != preparation.probe_source
            || current_report.store_medium != preparation.store_medium
        {
            return Err(Error::config(
                "store_prepared_admission_invalid",
                "prepared store report identity, freshness, probe source, or medium changed before open",
            ));
        }
        let open_event = build_runtime_event(&preparation.config, "open", now_secs);
        let sampled_existing_sqlite = preparation.config.backend == StoreBackendKind::Sqlite
            && current_report
                .resource_snapshot
                .sampled_store_file_bytes
                .is_some_and(|size| size > 0);
        let open_preflight = StoreOpenPreflight::new(capacity, &preparation, open_event.clone());
        let StorePlatformPreparation {
            config,
            runtime_budget_authority,
            runtime_budget: _,
            report_id: _,
            probe_source: _,
            store_medium: _,
            consumption: _,
        } = preparation;
        let mut sqlite_mount = None;
        let (engine, repair, schema_manifest): (
            Arc<dyn StoreEngine>,
            StoreRepairReport,
            StoreSchemaManifest,
        ) = {
            let admission_authority = StoreAdmissionAuthority::new();
            match config.backend {
                StoreBackendKind::InMemory => {
                    in_memory_engine(&config, capacity, admission_authority.clone(), now_secs)?
                }
                StoreBackendKind::Embedded => {
                    if config.data_path.is_some() {
                        let (engine, repair, manifest) =
                            EmbeddedStoreEngine::open_with_capacity_and_authority(
                                &config,
                                capacity,
                                admission_authority.clone(),
                                Some(&open_preflight),
                                now_secs,
                            )?;
                        (Arc::new(engine), repair, manifest)
                    } else {
                        (
                            Arc::new(EmbeddedStoreEngine::new_with_admission_authority(
                                capacity,
                                admission_authority.clone(),
                            )),
                            StoreRepairReport::clean(),
                            StoreSchemaManifest::new(config.backend, config.profile, now_secs),
                        )
                    }
                }
                StoreBackendKind::Sqlite => {
                    let (engine, manifest, observation, certificate) = sqlite_engine(
                        &config,
                        capacity,
                        admission_authority.clone(),
                        &open_preflight,
                    )?;
                    let repair = if observation.recovered_journal_bytes > 0 {
                        StoreRepairReport {
                            checked: true,
                            repaired: true,
                            findings: vec![format!(
                                "sqlite_rollback_journal_replayed bytes={}",
                                observation.recovered_journal_bytes
                            )],
                        }
                    } else {
                        StoreRepairReport::clean()
                    };
                    sqlite_mount = Some((observation, certificate));
                    (engine, repair, manifest)
                }
            }
        };
        let report = StoreOpenReport {
            sqlite: sqlite_mount.as_ref().map(|(o, _)| *o),
            backend: config.backend.as_str().to_string(),
            schema_id: schema_manifest.schema_id.clone(),
            schema_version: schema_manifest.schema_version,
            mount_mode: crate::StoreMountMode::ReadWrite,
            open_event_id: None,
            repair,
        };
        let clean_sqlite = report.sqlite.is_some_and(|o| !o.created);
        let certificate = if let Some((_, certificate)) = sqlite_mount {
            certificate
        } else {
            validate_transcript_query_engine_open_closure(engine.as_ref())
                .map_err(|e| Error::config("store_transcript_query_open_closure", e.to_string()))?;
            validate_post_turn_governance_engine_open_closure(engine.as_ref())
                .map_err(|e| Error::config("store_governance_job_open_closure", e.to_string()))?;
            validate_procedural_feedback_engine_open_closure(engine.as_ref())
                .map_err(|e| Error::config("store_procedural_job_open_closure", e.to_string()))?;
            build_subject_soul_open_certificate(engine.as_ref(), capacity)
                .map_err(|e| Error::config("store_subject_soul_open_closure", e.to_string()))?
        };
        let subject_soul_open_closure_certificate = Arc::new(certificate);
        let mut platform = Self {
            mounted_engine_id: Arc::as_ptr(&engine) as *const () as usize,
            config,
            capacity,
            engine,
            transaction_mutex: Arc::new(Mutex::new(())),
            schema_manifest,
            open_report: report,
            read_only_cursor_seed: None,
            runtime_budget_authority,
            subject_soul_open_closure_certificate,
        };
        // A peer can leave its write transaction between the initial sample and mount.
        // Sample the admitted generation before issuing a writable handle in that case.
        let refreshed_read_only = if platform.open_report.sqlite.is_some_and(|o| {
            o.recovered_journal_bytes > 0
                || (!o.created
                    && current_report
                        .resource_snapshot
                        .sampled_store_file_bytes
                        .is_none())
        }) {
            let r = platform.refresh_runtime_resource_snapshot(now_secs)?;
            r.filesystem_headroom
                .is_none_or(|s| s.writable_growth_bytes == 0)
                || r.resource_snapshot.sampled_store_file_bytes.is_none()
        } else {
            false
        };
        if open_preflight.clean_read_only_mount || refreshed_read_only {
            platform.open_report.mount_mode = crate::StoreMountMode::ReadOnlyCapacity;
        } else if !clean_sqlite {
            let event_id = open_event.event_id.clone();
            match platform.append_validated_event(open_event) {
                Ok(()) => platform.open_report.open_event_id = Some(event_id),
                Err(error)
                    if sampled_existing_sqlite
                        && error.stage() == super::super::error::STORE_MEDIUM_CAPACITY_STAGE =>
                {
                    platform.open_report.mount_mode = crate::StoreMountMode::ReadOnlyCapacity;
                }
                Err(error) => return Err(error),
            }
        }
        if platform.open_report.mount_mode == crate::StoreMountMode::ReadOnlyCapacity {
            platform.read_only_cursor_seed = Some(Arc::new(query_keyring::MountCursorSeed::new()?));
        }
        let report = platform.open_report.clone();
        Ok((platform, report))
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        self.engine.read_events()
    }

    pub(crate) fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        self.engine.read_metric_events(capacity)
    }

    #[inline(never)]
    pub(super) fn lock_transaction(
        &self,
        stage: &'static str,
    ) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.transaction_mutex
            .lock()
            .map_err(|_| Error::config(stage, "transaction mutex poisoned"))
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn verify_sqlite(
        config: &StoreBackendConfig,
    ) -> Result<super::super::error::SqliteVerificationReport> {
        if config.backend != StoreBackendKind::Sqlite {
            return Err(Error::config_code(
                "sqlite_store_verify",
                "sqlite_store_required",
            ));
        }
        let preparation = StorePlatformPreparation::prepare(config.clone(), None)?;
        let budget = &preparation.runtime_budget;
        super::super::sqlite::verify::run(
            config,
            StoreCapacityBudget::from_runtime_budget(budget.store_budget),
            &budget.governed_state_budget,
            |snapshot, capacity| {
                let _ = validate_subject_soul_open_snapshot(snapshot)?;
                validate_snapshot_import_contract(snapshot, &budget.governed_state_budget, capacity)
            },
        )
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn repair_sqlite(
        config: &StoreBackendConfig,
    ) -> Result<super::super::error::SqliteRepairOutcome> {
        if config.backend != StoreBackendKind::Sqlite {
            return Err(Error::config_code(
                "sqlite_store_repair",
                "sqlite_store_required",
            ));
        }
        let prep = StorePlatformPreparation::prepare(config.clone(), None)?;
        let budget = &prep.runtime_budget;
        let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
        let preflight = StoreOpenPreflight::new(
            capacity,
            &prep,
            build_runtime_event(config, "open", current_unix_secs()),
        );
        super::super::sqlite::repair::run(
            config,
            capacity,
            &preflight,
            &budget.governed_state_budget,
            |snapshot, capacity| {
                validate_subject_soul_open_snapshot(snapshot)?;
                validate_snapshot_import_contract(snapshot, &budget.governed_state_budget, capacity)
            },
        )
    }

    pub(crate) fn read_sqlite_metric_events(
        path: &Path,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        #[cfg(feature = "sqlite-store")]
        return crate::store_internal::sqlite::metrics::read_external(path, capacity);
        #[cfg(not(feature = "sqlite-store"))]
        {
            let _ = (path, capacity);
            Err(Error::config_code(
                "store_metric_events",
                "sqlite_backend_disabled",
            ))
        }
    }

    #[inline(never)]
    pub(crate) fn current_runtime_budget(&self, now_secs: u64) -> RuntimeBudgetReport {
        self.runtime_budget_authority.current_report(now_secs)
    }

    #[allow(
        dead_code,
        reason = "foundation API consumed by the production recall integration"
    )]
    pub(crate) fn with_recall_immutable_read_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        read: impl FnOnce(&mut RecallImmutableReadContext<'_>) -> Result<T>,
    ) -> Result<RecallImmutableReadSessionOutcome<T>> {
        self.with_immutable_read_session(runtime_budget, false, read)
    }

    pub(crate) fn with_long_term_catalog_immutable_read_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        read: impl FnOnce(&mut RecallImmutableReadContext<'_>) -> Result<T>,
    ) -> Result<RecallImmutableReadSessionOutcome<T>> {
        self.with_immutable_read_session(runtime_budget, true, read)
    }

    pub(super) fn with_immutable_read_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        catalog_mode: bool,
        read: impl FnOnce(&mut RecallImmutableReadContext<'_>) -> Result<T>,
    ) -> Result<RecallImmutableReadSessionOutcome<T>> {
        let now_secs = current_unix_secs();
        runtime_budget.validate_for_admission(now_secs)?;
        let active_report = crate::RuntimeBudgetLease::active_report(
            &self.runtime_budget_authority,
        )
        .ok_or_else(|| {
            Error::config(
                "recall_immutable_read_session_admission",
                "recall requires an active request-scoped runtime budget lease",
            )
        })?;
        if active_report.report_id != runtime_budget.report_id {
            return Err(Error::config(
                "recall_immutable_read_session_admission",
                "recall store session budget identity differs from the active request lease",
            ));
        }
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let mut session_open_count = 0u64;
        let session = self.engine.open_immutable_read_session(capacity)?;
        session_open_count = session_open_count.checked_add(1).ok_or_else(|| {
            Error::config(
                "recall_immutable_read_session",
                "immutable session-open count overflow",
            )
        })?;
        let context = if catalog_mode {
            RecallImmutableReadContext::new_catalog(session)?
        } else {
            RecallImmutableReadContext::new(session)
        };
        let mut context = context.with_subject_soul_open_closure_certificate(
            self.subject_soul_open_closure_certificate().clone(),
        );
        let output = read(&mut context)?;
        let mut receipt_count = 0u64;
        let (receipt, read_set) = context.finish()?;
        receipt_count = receipt_count.checked_add(1).ok_or_else(|| {
            Error::config(
                "recall_immutable_read_session",
                "immutable receipt count overflow",
            )
        })?;
        Ok(RecallImmutableReadSessionOutcome {
            output,
            receipt,
            read_set,
            session_open_count,
            receipt_count,
        })
    }

    pub(crate) fn refresh_runtime_resource_snapshot(
        &self,
        now_secs: u64,
    ) -> Result<RuntimeBudgetReport> {
        self.runtime_budget_authority.refresh(now_secs)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn refresh_runtime_resource_snapshot_for_nonproduction_harness(
        &self,
    ) -> Result<RuntimeBudgetReport> {
        self.refresh_runtime_resource_snapshot(current_unix_secs())
    }

    pub(crate) fn refresh_runtime_resource_snapshot_if_stale(
        &self,
        now_secs: u64,
    ) -> Result<RuntimeBudgetReport> {
        let current = self.current_runtime_budget(now_secs);
        if current.resource_snapshot.stale {
            return self.refresh_runtime_resource_snapshot(now_secs);
        }
        Ok(current)
    }

    pub fn open_in_memory(config: StoreBackendConfig) -> Result<Self> {
        if config.backend != StoreBackendKind::InMemory {
            return Err(Error::config(
                "store_backend_config",
                "open_in_memory requires in-memory backend config",
            ));
        }
        Self::open(config)
    }

    pub fn config(&self) -> &StoreBackendConfig {
        &self.config
    }

    pub(crate) fn learning_store_authority_digest(&self) -> String {
        let backend_identity = match (self.config.backend, self.config.data_path.as_deref()) {
            (_, Some(path)) => {
                let bytes = path.as_os_str().as_encoded_bytes();
                format!("path:sha256:{:x}", Sha256::digest(bytes))
            }
            (StoreBackendKind::InMemory | StoreBackendKind::Embedded, None) => {
                format!("process:{:#x}", self.mounted_engine_id)
            }
            (StoreBackendKind::Sqlite, None) => "path:missing".to_string(),
        };
        format!(
            "sha256:{:x}",
            Sha256::digest(format!(
                "learning_store_authority_v1\0{}\0{}\0{}",
                self.config.backend.as_str(),
                self.config.schema_id,
                backend_identity
            ))
        )
    }

    pub const fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    pub(crate) fn runtime_budget_authority(&self) -> Arc<RuntimeBudgetAuthority> {
        self.runtime_budget_authority.clone()
    }

    pub(crate) fn engine_for_subject_soul(&self) -> &dyn StoreEngine {
        self.engine.as_ref()
    }

    pub(crate) fn subject_soul_open_closure_certificate(&self) -> &StoreOpenClosureCertificate {
        self.subject_soul_open_closure_certificate.as_ref()
    }

    pub fn open_report(&self) -> &StoreOpenReport {
        &self.open_report
    }

    pub(crate) fn exact_runtime_skill_manifest_materializer_available(&self) -> bool {
        self.schema_manifest.schema_id == STORE_SCHEMA_ID
            && self.schema_manifest.schema_version == STORE_SCHEMA_VERSION
            && self.schema_manifest.backend == self.config.backend.as_str()
            && self.schema_manifest.profile == self.config.profile.as_str()
            && self.schema_manifest.memory_system_kind == self.config.memory_system_kind.as_str()
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn commit_governed_memory_transaction(
        &self,
        batch: StoreMutationBatch,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_with_preconditions(batch, &[])
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn commit_governed_memory_transaction_with_preconditions(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, &[]),
            None,
            None,
            None,
            None,
        )
    }

    pub(crate) fn commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, blob_preconditions),
            None,
            Some(runtime_budget),
            None,
            None,
        )
    }

    pub(crate) fn commit_authorized_long_term_control_transaction(
        &self,
        batch: StoreMutationBatch,
        json: &[StoreJsonPrecondition],
        blobs: &[StoreBlobPrecondition],
        authority: &crate::runtime::LongTermControlAuthorization,
        budget: &RuntimeBudgetReport,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions {
                json,
                blobs,
                long_term_control_authority: Some(authority),
            },
            None,
            Some(budget),
            None,
            None,
        )
    }

    pub(crate) fn commit_governed_memory_transaction_with_runtime_budget_at(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        runtime_budget: &RuntimeBudgetReport,
        runtime_timestamp_unix_secs: u64,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, &[]),
            None,
            Some(runtime_budget),
            Some(runtime_timestamp_unix_secs),
            None,
        )
    }

    pub(crate) fn commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
        runtime_budget: &RuntimeBudgetReport,
        runtime_timestamp_unix_secs: u64,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, blob_preconditions),
            None,
            Some(runtime_budget),
            Some(runtime_timestamp_unix_secs),
            None,
        )
    }

    pub(crate) fn commit_governed_graph_repair_transaction_with_runtime_budget(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        authority: GraphRepairAuthority,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, &[]),
            Some(authority),
            Some(runtime_budget),
            None,
            None,
        )
    }

    pub(crate) fn commit_memory_mutation_operation_with_runtime_budget(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        operation: StoreMutationOperationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<StoreMutationOperationOutcome> {
        self.commit_memory_mutation_operation_with_blob_preconditions_and_runtime_budget(
            batch,
            preconditions,
            &[],
            operation,
            runtime_budget,
        )
    }

    pub(crate) fn commit_memory_mutation_operation_with_blob_preconditions_and_runtime_budget(
        &self,
        batch: StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        blob_preconditions: &[StoreBlobPrecondition],
        operation: StoreMutationOperationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<StoreMutationOperationOutcome> {
        operation.identity.validate_contract()?;
        if batch.scope.memory_space_id != operation.identity.memory_space_id()
            || batch.scope.subject_id != operation.identity.mounted_subject_id()
            || batch.transaction_id != operation.transaction_id
        {
            return Err(Error::invalid_input(
                "memory_mutation_operation_scope",
                "operation identity or transaction id differs from the governed batch scope",
            ));
        }
        if let Some(receipt) = self.load_committed_mutation_operation(&operation)? {
            return Ok(StoreMutationOperationOutcome::Replayed { receipt });
        }
        let commit = self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(preconditions, blob_preconditions),
            None,
            Some(runtime_budget),
            Some(operation.committed_at_unix_secs),
            Some(&operation),
        );
        match commit {
            Ok(report) => {
                let receipt = self
                    .load_committed_mutation_operation(&operation)?
                    .ok_or_else(|| {
                        Error::config(
                            "memory_mutation_operation_commit",
                            "committed operation receipt is missing after store commit",
                        )
                    })?;
                Ok(StoreMutationOperationOutcome::Committed { receipt, report })
            }
            Err(error) if error.stage() == "memory_write_transaction_precondition_failed" => {
                match self.load_committed_mutation_operation(&operation)? {
                    Some(receipt) => Ok(StoreMutationOperationOutcome::Replayed { receipt }),
                    None => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn preflight_memory_mutation_operation(
        &self,
        operation: &StoreMutationOperationPreflight,
    ) -> Result<Option<MemoryMutationReceipt>> {
        operation.identity.validate_contract()?;
        self.load_committed_mutation_operation_parts(
            &operation.identity,
            Some(&operation.intent_digest),
        )
    }

    pub(super) fn load_committed_mutation_operation(
        &self,
        operation: &StoreMutationOperationPlan,
    ) -> Result<Option<MemoryMutationReceipt>> {
        self.load_committed_mutation_operation_parts(
            &operation.identity,
            Some(&operation.intent_digest),
        )
    }

    /// Internal reconciliation replay only: its content-addressed identity was
    /// derived from the complete claimed job, before any new page is planned.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn read_reconciliation_page_operation(
        &self,
        authority: &bm_core::memory::ProceduralReconciliationPageAuthorityV1,
    ) -> Result<Option<MemoryMutationReceipt>> {
        self.load_committed_mutation_operation_parts(&authority.operation, None)
    }

    pub(super) fn load_committed_mutation_operation_parts(
        &self,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: Option<&str>,
    ) -> Result<Option<MemoryMutationReceipt>> {
        let key = identity.storage_key();
        let addresses = [
            (MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(), key.clone()),
            (MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(), key.clone()),
        ];
        for (namespace, key) in &addresses {
            admit_store_json_address(namespace, key, "memory_mutation_operation_pair_read")?;
        }
        let pair = self
            .engine
            .read_consistent_known_keys(&addresses, &[], false, self.capacity)?;
        let receipt = pair
            .json
            .iter()
            .find(|document| document.namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE)
            .and_then(|document| document.value.clone())
            .map(bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>)
            .transpose()
            .map_err(|error| Error::config("memory_mutation_receipt_read", error.to_string()))?;
        let audit = pair
            .json
            .iter()
            .find(|document| document.namespace == MEMORY_MUTATION_AUDIT_NAMESPACE)
            .and_then(|document| document.value.clone())
            .map(bm_core::compact_runtime::json::from_value::<MemoryMutationAuditRecord>)
            .transpose()
            .map_err(|error| Error::config("memory_mutation_audit_read", error.to_string()))?;
        match (receipt, audit) {
            (None, None) => Ok(None),
            (Some(receipt), Some(audit)) => {
                receipt
                    .classify_replay(identity, intent_digest.unwrap_or(&receipt.intent_digest))
                    .map_err(|error| {
                        if error.class() == Some(bm_core::ErrorClass::Conflict) {
                            error
                        } else {
                            Error::config(
                                "memory_write_transaction_repair_required",
                                format!("invalid durable mutation receipt: {error}"),
                            )
                        }
                    })?;
                audit.validate_contract().map_err(|error| {
                    Error::config(
                        "memory_write_transaction_repair_required",
                        format!("invalid authoritative mutation audit: {error}"),
                    )
                })?;
                if audit.audit_record_id != receipt.audit_record_id
                    || audit.identity != receipt.identity
                    || audit.intent_digest != receipt.intent_digest
                    || audit.effect_plan_digest != receipt.effect_plan_digest
                    || audit.transaction_id != receipt.transaction_id
                    || audit.effect != receipt.effect
                    || audit.changed_count != receipt.changed_count
                    || audit.committed_at_unix_secs != receipt.committed_at_unix_secs
                {
                    return Err(Error::config(
                        "memory_write_transaction_repair_required",
                        "mutation receipt and authoritative audit binding differ",
                    ));
                }
                Ok(Some(receipt))
            }
            _ => Err(Error::config(
                "memory_write_transaction_repair_required",
                "mutation receipt and authoritative audit must exist together",
            )),
        }
    }

    pub(super) fn commit_governed_memory_transaction_authorized(
        &self,
        batch: StoreMutationBatch,
        commit_preconditions: StoreCommitPreconditions<'_>,
        graph_repair_authority: Option<GraphRepairAuthority>,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
        runtime_timestamp_unix_secs: Option<u64>,
        mutation_operation: Option<&StoreMutationOperationPlan>,
    ) -> Result<StoreMutationBatchReport> {
        self.commit_governed_memory_transaction_with_intake_authority(
            batch,
            commit_preconditions,
            graph_repair_authority,
            pinned_runtime_budget,
            runtime_timestamp_unix_secs,
            mutation_operation,
            None,
        )
    }

    #[inline(never)]
    pub(super) fn lower_batch_mutations_to_engine(
        &self,
        batch: &StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        operation_capacity: StoreCapacityBudget,
        transaction_timestamp: u64,
        subject_soul_authorized: bool,
    ) -> Result<(Vec<(String, String, String)>, Vec<StoreEngineMutation>)> {
        let graph_scopes = if batch.mutations.iter().any(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, .. }
                    | StoreMutation::DeleteJson { namespace, .. }
                    if is_graph_namespace(namespace)
            )
        }) {
            graph_transaction_scopes(batch, preconditions)?
        } else {
            Vec::new()
        };

        let mut engine_mutations = Vec::new();

        for mutation in &batch.mutations {
            match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    event_kind,
                    plane,
                    record_key,
                } => {
                    ensure_batch_json_address(namespace, key)?;
                    enforce_logical_key_budget(
                        operation_capacity,
                        namespace,
                        key,
                        "memory_write_transaction",
                    )
                    .map_err(|error| {
                        memory_write_transaction_preflight_error_for_authority(
                            error,
                            subject_soul_authorized,
                        )
                    })?;
                    engine_mutations.push(StoreEngineMutation::PutJson {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        value: value.clone(),
                    });
                    // CTQ postings/catalog documents are a derived closure of the
                    // authoritative transcript/head mutation in this same batch.
                    // Emitting one event per term posting causes unbounded audit-log
                    // amplification while adding no independent owner fact.
                    if !transcript_query_namespace_is_derived(namespace) {
                        let event_scope =
                            graph_effect_event_scope(&batch.scope, namespace, key, &graph_scopes);
                        let event = self.build_batch_event_in_scope(
                            StoreBatchEventContext {
                                batch,
                                event_scope,
                                transaction_timestamp,
                                kind: event_kind.clone(),
                                plane,
                                record_key,
                            },
                            stable_hash_json(value).map_err(|error| {
                                memory_write_transaction_preflight_error_for_authority(
                                    error,
                                    subject_soul_authorized,
                                )
                            })?,
                        );
                        enforce_event_key_budget(
                            operation_capacity,
                            &event,
                            "memory_write_transaction",
                        )
                        .map_err(|error| {
                            memory_write_transaction_preflight_error_for_authority(
                                error,
                                subject_soul_authorized,
                            )
                        })?;
                        engine_mutations.push(StoreEngineMutation::AppendEvent {
                            event: Box::new(event),
                        });
                    }
                }
                StoreMutation::DeleteJson {
                    namespace,
                    key,
                    event_kind,
                    plane,
                    record_key,
                } => {
                    ensure_batch_json_address(namespace, key)?;
                    enforce_logical_key_budget(
                        operation_capacity,
                        namespace,
                        key,
                        "memory_write_transaction",
                    )
                    .map_err(|error| {
                        memory_write_transaction_preflight_error_for_authority(
                            error,
                            subject_soul_authorized,
                        )
                    })?;
                    let event_scope =
                        graph_effect_event_scope(&batch.scope, namespace, key, &graph_scopes);
                    let event_template =
                        self.build_batch_event_template_in_scope(StoreBatchEventContext {
                            batch,
                            event_scope,
                            transaction_timestamp,
                            kind: event_kind.clone(),
                            plane,
                            record_key,
                        });
                    engine_mutations.push(StoreEngineMutation::DeleteJsonIfPresent {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        event_template: Box::new(event_template),
                    });
                }
                StoreMutation::PutBlob {
                    namespace,
                    key,
                    value,
                    event_kind,
                    plane,
                    record_key,
                } => {
                    ensure_batch_blob_address(namespace, key, Some(value))?;
                    enforce_logical_key_budget(
                        operation_capacity,
                        namespace,
                        key,
                        "memory_write_transaction",
                    )
                    .map_err(|error| {
                        memory_write_transaction_preflight_error_for_authority(
                            error,
                            subject_soul_authorized,
                        )
                    })?;
                    let event = self.build_batch_event(
                        batch,
                        transaction_timestamp,
                        event_kind.clone(),
                        plane,
                        record_key,
                        stable_hash_hex(value),
                    );
                    enforce_event_key_budget(
                        operation_capacity,
                        &event,
                        "memory_write_transaction",
                    )
                    .map_err(|error| {
                        memory_write_transaction_preflight_error_for_authority(
                            error,
                            subject_soul_authorized,
                        )
                    })?;
                    engine_mutations.push(StoreEngineMutation::PutBlob {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        value: value.clone(),
                    });
                    engine_mutations.push(StoreEngineMutation::AppendEvent {
                        event: Box::new(event),
                    });
                }
                StoreMutation::DeleteBlob {
                    namespace,
                    key,
                    event_kind,
                    plane,
                    record_key,
                } => {
                    ensure_batch_blob_address(
                        namespace,
                        key,
                        self.engine.get_blob(namespace, key)?.as_deref(),
                    )?;
                    enforce_logical_key_budget(
                        operation_capacity,
                        namespace,
                        key,
                        "memory_write_transaction",
                    )
                    .map_err(|error| {
                        memory_write_transaction_preflight_error_for_authority(
                            error,
                            subject_soul_authorized,
                        )
                    })?;
                    let event_template = self.build_batch_event_template(
                        batch,
                        transaction_timestamp,
                        event_kind.clone(),
                        plane,
                        record_key,
                    );
                    engine_mutations.push(StoreEngineMutation::DeleteBlobIfPresent {
                        namespace: namespace.clone(),
                        key: key.clone(),
                        event_template: Box::new(event_template),
                    });
                }
                StoreMutation::AppendEvent { event } => {
                    enforce_event_key_budget(operation_capacity, event, "memory_write_transaction")
                        .map_err(|error| {
                            memory_write_transaction_preflight_error_for_authority(
                                error,
                                subject_soul_authorized,
                            )
                        })?;
                    engine_mutations.push(StoreEngineMutation::AppendEvent {
                        event: event.clone(),
                    });
                }
            }
        }

        Ok((graph_scopes, engine_mutations))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub(super) fn commit_governed_memory_transaction_with_intake_authority(
        &self,
        mut batch: StoreMutationBatch,
        commit_preconditions: StoreCommitPreconditions<'_>,
        graph_repair_authority: Option<GraphRepairAuthority>,
        pinned_runtime_budget: Option<&RuntimeBudgetReport>,
        runtime_timestamp_unix_secs: Option<u64>,
        mutation_operation: Option<&StoreMutationOperationPlan>,
        intake_authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
    ) -> Result<StoreMutationBatchReport> {
        let mut preconditions = commit_preconditions.json.to_vec();
        let blob_preconditions = commit_preconditions.blobs;
        let transaction_timestamp =
            canonical_transaction_timestamp(&batch, runtime_timestamp_unix_secs)?;
        self.append_conversation_derived_ref_recall_index_closure(
            &mut batch,
            &mut preconditions,
            transaction_timestamp,
        )?;
        self.append_recall_owner_scope_binding_closure(&mut batch, &mut preconditions)?;
        self.append_control_plane_scope_manifest_closure(&mut batch, &mut preconditions)?;
        crate::store_internal::perception::append_perception_soul_source_closure(
            self,
            &mut batch.mutations,
            &mut preconditions,
        )?;
        if batch.transaction_id.trim().is_empty() {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                "transaction_id is required",
            ));
        }
        if batch.operation.trim().is_empty() {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                "operation is required",
            ));
        }
        let owned_runtime_budget;
        let runtime_budget = if let Some(runtime_budget) = pinned_runtime_budget {
            runtime_budget
        } else {
            owned_runtime_budget = self.current_runtime_budget(current_unix_secs());
            &owned_runtime_budget
        };
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "store transaction requires a fresh runtime budget report",
            ));
        }
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);

        super::super::procedural_feedback::source_dependents::append(
            self,
            &mut batch,
            &mut preconditions,
            mutation_operation.map(|operation| &operation.identity),
            transaction_timestamp,
            operation_capacity,
        )?;
        super::super::procedural_feedback::transcript_control::append(
            self,
            &mut batch,
            &mut preconditions,
            mutation_operation,
            transaction_timestamp,
            operation_capacity,
        )?;
        super::super::procedural_feedback::runtime_skill_control::append(
            self,
            &mut batch,
            &mut preconditions,
            mutation_operation,
            transaction_timestamp,
            operation_capacity,
        )?;
        append_mutation_operation_records(
            &mut batch,
            &mut preconditions,
            mutation_operation,
            transaction_timestamp,
        )?;

        validate_batch_mutation_namespaces(&batch, &preconditions, |namespace, key| {
            self.engine.get_blob(namespace, key)
        })?;
        if batch.mutations.iter().any(|change|matches!(change,StoreMutation::PutJson {namespace,..}
            if matches!(namespace.as_str(),super::compaction::CHECKPOINT|super::compaction::GOVERNANCE)))
            && mutation_operation.is_none_or(|plan|plan.identity().operation_kind()!=MemoryMutationOperationKind::ConversationCompaction) {
            return Err(Error::config_code(super::compaction::STAGE,"checkpoint_requires_governed_operation"));
        }
        let subject_soul_authorized =
            mutation_operation.is_some_and(StoreMutationOperationPlan::subject_soul_authorized);
        validate_protected_json_mutation_preconditions(
            &batch,
            &preconditions,
            subject_soul_authorized,
        )?;
        validate_mutation_operation_closure(&batch, &preconditions, mutation_operation)?;
        super::super::agent_tool_experience::validate_agent_tool_experience_transition_preconditions(
            &batch,
            &preconditions,
        )?;
        validate_recall_index_mutation_closure(
            &batch,
            |namespace, key| self.engine.get_json_value(namespace, key),
            |namespace, key| self.engine.get_blob(namespace, key),
        )?;
        validate_evidence_effect_address_closure(&batch, &preconditions)?;
        validate_governed_owner_facet_closure(&batch, &preconditions)?;
        validate_graph_manifest_closure(&batch, &preconditions)?;
        validate_control_audit_closure(&batch, &preconditions)?;
        validate_evidence_lifecycle_closure(&batch)?;

        let (graph_scopes, engine_mutations) = self.lower_batch_mutations_to_engine(
            &batch,
            &preconditions,
            operation_capacity,
            transaction_timestamp,
            subject_soul_authorized,
        )?;

        let mut governed_json_reads =
            governed_transaction_dependency_json_reads(&batch, &preconditions)?;
        governed_json_reads.extend(self.procedural_transaction_dependency_json_reads(
            &batch,
            &preconditions,
            operation_capacity,
        )?);
        let mut request = StoreTransactionRequest::new(
            batch.transaction_id.clone(),
            preconditions,
            engine_mutations,
            Some(Box::new(batch.clone())),
        )
        .with_blob_preconditions(blob_preconditions.to_vec())
        .with_governed_long_term_retention_limit(
            runtime_budget
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
        )
        .with_governed_runtime_skill_owner_limit(
            runtime_budget
                .governed_state_budget
                .max_retained_runtime_skill_owners_per_scope,
        )
        .with_agent_tool_experience_budget(
            crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget {
                max_owners_per_subject: runtime_budget
                    .governed_state_budget
                    .max_agent_tool_experience_owners_per_subject,
                max_revisions_per_owner: runtime_budget
                    .governed_state_budget
                    .max_agent_tool_experience_revisions_per_owner,
                max_evidence_refs_per_owner: runtime_budget
                    .governed_state_budget
                    .max_agent_tool_experience_evidence_refs_per_owner,
            },
        )
        .include_governed_json_reads(governed_json_reads);
        if let Some(authority) = commit_preconditions
            .long_term_control_authority
            .or_else(|| {
                mutation_operation
                    .and_then(|operation| operation.long_term_control_authority.as_ref())
            })
        {
            request = request.authorize_long_term_control(authority.clone());
        }
        if let Some(authority) = intake_authority {
            if authority.store_authority_digest != self.learning_store_authority_digest()
                || authority.store_incarnation
                    != self.procedural_store_incarnation(&authority.evidence.memory_space_id)?
            {
                return Err(Error::config(
                    "procedural_intake_authority",
                    "submission proof belongs to another Store",
                ));
            }
            request = request.authorize_procedural_intake(authority.clone());
        }
        if let Some(authority) = mutation_operation
            .and_then(|operation| operation.procedural_mutation_authority.as_ref())
        {
            request = request.authorize_procedural_mutation(authority.clone());
        }
        if batch.mutations.iter().any(|mutation| {
            matches!(mutation,
                StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. }
                    if matches!(namespace.as_str(),
                        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                            | crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                            | crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE))
        }) {
            request = request.include_governed_json_prefix_reads(
                [
                    crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                ]
                .into_iter()
                .map(|namespace| (namespace.to_string(), String::new())),
            );
        }
        if batch_withdraws_transcript_sources(&batch) {
            request = request.include_governed_json_prefix_reads(
                [
                    MEMORY_GRAPH_MANIFEST_NAMESPACE,
                    MEMORY_GRAPH_REVISION_NAMESPACE,
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    MEMORY_GRAPH_INDEX_NAMESPACE,
                    MEMORY_GRAPH_NODE_NAMESPACE,
                    MEMORY_GRAPH_EDGE_NAMESPACE,
                    MEMORY_GRAPH_BACKLINK_NAMESPACE,
                ]
                .into_iter()
                .map(|namespace| (namespace.to_string(), String::new())),
            );
        }
        if !graph_scopes.is_empty() {
            for (_, _, scope_digest) in &graph_scopes {
                let prefix = format!("scope:{scope_digest}:doc:");
                request = request.include_governed_json_prefix_reads(
                    [
                        MEMORY_GRAPH_MANIFEST_NAMESPACE,
                        MEMORY_GRAPH_REVISION_NAMESPACE,
                        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                        MEMORY_GRAPH_INDEX_NAMESPACE,
                        MEMORY_GRAPH_NODE_NAMESPACE,
                        MEMORY_GRAPH_EDGE_NAMESPACE,
                        MEMORY_GRAPH_BACKLINK_NAMESPACE,
                    ]
                    .into_iter()
                    .map(|namespace| (namespace.to_string(), prefix.clone())),
                );
            }
        }
        if let Some(authority) = graph_repair_authority {
            request = request.authorize_graph_repair(authority);
        }
        let admission = self.store_transaction_admission_for_report(runtime_budget)?;
        let engine_report = self
            .engine
            .commit_transaction_admitted(&request, &admission)
            .map_err(|error| {
                memory_write_transaction_commit_error(error, subject_soul_authorized)
            })?;

        Ok(StoreMutationBatchReport {
            transaction_id: batch.transaction_id,
            admitted: true,
            committed: true,
            mutations: batch.mutations.len(),
            events: engine_report.appended_events,
            changed_json: engine_report.changed_json,
            changed_blobs: engine_report.changed_blobs,
            budget_report: engine_report.budget_report,
            event_ids: engine_report.event_ids,
        })
    }

    #[inline(never)]
    pub(super) fn append_recall_owner_scope_binding_closure(
        &self,
        batch: &mut StoreMutationBatch,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let mut plans = Vec::new();
        let mut seen = BTreeSet::new();
        for mutation in &batch.mutations {
            let plan = match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if recall_index_namespace_for_json_owner(namespace).is_some() => {
                    let digest =
                        RecallIndexAddress::json(namespace, key, 1, 0, value)?.content_sha256;
                    Some(("json", namespace.as_str(), key.as_str(), Some(digest)))
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if recall_index_namespace_for_json_owner(namespace).is_some() =>
                {
                    Some(("json", namespace.as_str(), key.as_str(), None))
                }
                StoreMutation::PutBlob {
                    namespace,
                    key,
                    value,
                    ..
                } if recall_index_namespace_for_blob_owner(namespace).is_some() => {
                    let digest =
                        RecallIndexAddress::blob(namespace, key, 1, 0, value)?.content_sha256;
                    Some(("blob", namespace.as_str(), key.as_str(), Some(digest)))
                }
                StoreMutation::DeleteBlob { namespace, key, .. }
                    if recall_index_namespace_for_blob_owner(namespace).is_some() =>
                {
                    Some(("blob", namespace.as_str(), key.as_str(), None))
                }
                _ => None,
            };
            let Some((owner_kind, owner_namespace, owner_key, content_digest)) = plan else {
                continue;
            };
            let identity = (
                owner_kind.to_string(),
                owner_namespace.to_string(),
                owner_key.to_string(),
            );
            if !seen.insert(identity.clone()) {
                return Err(Error::config(
                    "recall_owner_scope_binding",
                    "one transaction cannot mutate the same recall owner twice",
                ));
            }
            plans.push((identity.0, identity.1, identity.2, content_digest));
        }
        for (owner_kind, owner_namespace, owner_key, content_digest) in plans {
            let binding_key =
                recall_owner_scope_binding_key(&owner_kind, &owner_namespace, &owner_key)?;
            let previous = self
                .engine
                .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?;
            preconditions.push(match previous.clone() {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key.clone(),
                },
            });
            match content_digest {
                Some(content_digest) => {
                    if let Some(previous) = previous {
                        let previous = bm_core::compact_runtime::json::from_value::<
                            RecallOwnerScopeBinding,
                        >(previous)
                        .map_err(|error| {
                            Error::config(
                                "recall_owner_scope_binding",
                                format!("existing binding decode failed: {error}"),
                            )
                        })?;
                        previous.validate()?;
                        if previous.memory_space_id != batch.scope.memory_space_id
                            || previous.mounted_subject_id != batch.scope.subject_id
                        {
                            return Err(Error::config(
                                "recall_owner_scope_binding",
                                "recall owner is already bound to another exact subject scope",
                            ));
                        }
                    }
                    let binding = RecallOwnerScopeBinding::build(
                        &batch.scope.memory_space_id,
                        &batch.scope.subject_id,
                        &owner_kind,
                        &owner_namespace,
                        &owner_key,
                        &content_digest,
                    )?;
                    batch.mutations.push(StoreMutation::PutJson {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        key: binding_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(binding).map_err(
                            |error| Error::config("recall_owner_scope_binding", error.to_string()),
                        )?,
                        event_kind: MemoryStoreEventKind::MemoryMaintenance,
                        plane: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        record_key: binding_key,
                    });
                }
                None => {
                    let previous = previous.ok_or_else(|| {
                        Error::config(
                            "recall_owner_scope_binding",
                            "recall owner delete requires an existing exact scope binding",
                        )
                    })?;
                    let previous = bm_core::compact_runtime::json::from_value::<
                        RecallOwnerScopeBinding,
                    >(previous)
                    .map_err(|error| {
                        Error::config(
                            "recall_owner_scope_binding",
                            format!("existing binding decode failed: {error}"),
                        )
                    })?;
                    previous.validate()?;
                    if previous.memory_space_id != batch.scope.memory_space_id
                        || previous.mounted_subject_id != batch.scope.subject_id
                    {
                        return Err(Error::config(
                            "recall_owner_scope_binding",
                            "recall owner delete scope differs from its exact binding",
                        ));
                    }
                    batch.mutations.push(StoreMutation::DeleteJson {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        key: binding_key.clone(),
                        event_kind: MemoryStoreEventKind::MemoryMaintenance,
                        plane: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        record_key: binding_key,
                    });
                }
            }
        }
        Ok(())
    }
}
