#![allow(unused_imports)]
use super::*;

impl FileStoreEngine {
    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub fn open_with_capacity(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
    ) -> Result<(Self, StoreRepairReport, StoreSchemaManifest)> {
        let open_preflight = StoreOpenPreflight::for_nonproduction_harness(config, capacity)?;
        Self::open_internal(
            config,
            capacity,
            StoreAdmissionAuthority::new(),
            Some(&open_preflight),
        )
    }

    pub(crate) fn open_with_capacity_and_authority(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: &StoreOpenPreflight,
    ) -> Result<(Self, StoreRepairReport, StoreSchemaManifest)> {
        Self::open_internal(config, capacity, admission_authority, Some(open_preflight))
    }

    pub(super) fn open_internal(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        admission_authority: StoreAdmissionAuthority,
        open_preflight: Option<&StoreOpenPreflight>,
    ) -> Result<(Self, StoreRepairReport, StoreSchemaManifest)> {
        let root = config
            .data_path
            .clone()
            .ok_or_else(|| Error::config("file_store_open", "file store root is required"))?;
        fs::create_dir_all(&root).map_err(|error| Error::io("file_store_open", error))?;
        let root = fs::canonicalize(&root).map_err(|error| Error::io("file_store_open", error))?;
        let engine = Self {
            local_root_gate: canonical_root_gate(&root)?,
            root,
            fsync: config.fsync,
            capacity,
            path_budget: config.path_budget,
            lock_timeout: config.lock_timeout,
            admission_authority,
        };
        let existing_manifest = engine.validate_existing_manifest_read_only(config)?;
        if let Some(manifest) = existing_manifest.as_ref() {
            engine.run_open_preflight(manifest, open_preflight)?;
        }
        engine.ensure_missing_manifest_store_is_empty()?;
        let (repair, manifest) = {
            let _lock = if existing_manifest.is_some() {
                engine.acquire_existing_backend_lock(true, "file_store_open")?
            } else {
                engine.acquire_backend_lock(true, "file_store_open")?
            };
            engine.ensure_missing_manifest_store_is_empty()?;
            let recovery_plan =
                if let Some(manifest) = engine.validate_existing_manifest_read_only(config)? {
                    engine.run_open_preflight(&manifest, open_preflight)?
                } else {
                    None
                };
            engine.recover_validated_transaction(recovery_plan)?;
            fs::create_dir_all(engine.root.join("events"))
                .map_err(|error| Error::io("file_store_open", error))?;
            fs::create_dir_all(engine.root.join("kv"))
                .map_err(|error| Error::io("file_store_open", error))?;
            fs::create_dir_all(engine.root.join("blob"))
                .map_err(|error| Error::io("file_store_open", error))?;
            fs::create_dir_all(engine.root.join("snapshots"))
                .map_err(|error| Error::io("file_store_open", error))?;
            (
                engine.repair_orphan_tmp_files(config.repair_policy)?,
                engine.open_or_create_manifest(config)?,
            )
        };
        Ok((engine, repair, manifest))
    }

    pub(super) fn acquire_backend_lock(
        &self,
        exclusive: bool,
        stage: &'static str,
    ) -> Result<FileBackendLock<'_>> {
        self.acquire_backend_lock_internal(exclusive, stage, true)
    }

    pub(super) fn acquire_existing_backend_lock(
        &self,
        exclusive: bool,
        stage: &'static str,
    ) -> Result<FileBackendLock<'_>> {
        self.acquire_backend_lock_internal(exclusive, stage, false)
    }

    pub(super) fn acquire_backend_lock_internal(
        &self,
        exclusive: bool,
        stage: &'static str,
        create_if_missing: bool,
    ) -> Result<FileBackendLock<'_>> {
        let local_root_gate = self.local_root_gate.lock().map_err(|_| {
            Error::config(
                "store_transaction_lock_failed",
                "canonical file-store root lock is poisoned",
            )
        })?;
        let lock = OpenOptions::new()
            .create(create_if_missing)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(TRANSACTION_LOCK_FILE))
            .map_err(|error| Error::io(stage, error))?;
        let started = Instant::now();
        loop {
            let result = if exclusive {
                lock.try_lock()
            } else {
                lock.try_lock_shared()
            };
            match result {
                Ok(()) => {
                    return Ok(FileBackendLock {
                        _advisory_lock: lock,
                        _local_root_gate: local_root_gate,
                    });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    if started.elapsed() >= self.lock_timeout {
                        return Err(Error::config(
                            "store_transaction_busy",
                            format!("timed out acquiring file backend lock for {stage}"),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Error::io("store_transaction_lock_failed", error));
                }
            }
        }
    }

    pub(super) fn ensure_missing_manifest_store_is_empty(&self) -> Result<()> {
        let manifest_path = self.root.join("manifest.json");
        if manifest_path
            .try_exists()
            .map_err(|error| Error::io("file_store_manifest", error))?
        {
            return Ok(());
        }

        let transaction_exists = self
            .transaction_marker_path()
            .try_exists()
            .map_err(|error| Error::io("file_store_manifest", error))?;
        let persistent_state_exists = transaction_exists
            || ["kv", "blob", "events", "snapshots"].into_iter().try_fold(
                false,
                |found, lane| {
                    if found {
                        Ok(true)
                    } else {
                        contains_persistent_file(&self.root.join(lane))
                    }
                },
            )?;
        if persistent_state_exists {
            return Err(Error::config(
                "file_store_manifest",
                "manifest is missing for a non-empty file store",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_existing_manifest_read_only(
        &self,
        config: &StoreBackendConfig,
    ) -> Result<Option<StoreSchemaManifest>> {
        let path = self.root.join("manifest.json");
        let Some(bytes) = read_file_bounded(
            &path,
            self.capacity
                .snapshot_max_bytes
                .min(self.capacity.import_max_bytes),
            "file_store_manifest",
        )?
        else {
            return Ok(None);
        };
        let identity: Value = bm_core::compact_runtime::json::from_slice(&bytes)
            .map_err(|error| Error::config("file_store_manifest", error.to_string()))?;
        if identity.get("schema_id").and_then(Value::as_str) != Some(STORE_SCHEMA_ID)
            || identity.get("schema_version").and_then(Value::as_u64)
                != Some(u64::from(STORE_SCHEMA_VERSION))
        {
            return Err(Error::config(
                "store_rebuild_required",
                "persistent File Store schema differs from this clean-break runtime; delete and recreate the Store",
            ));
        }
        let manifest: StoreSchemaManifest = bm_core::compact_runtime::json::from_value(identity)
            .map_err(|error| Error::config("file_store_manifest", error.to_string()))?;
        manifest.validate_against(
            config.backend,
            config.profile,
            config.memory_system_kind,
            "file_store_manifest",
        )?;
        Ok(Some(manifest))
    }

    pub(super) fn run_open_preflight(
        &self,
        manifest: &StoreSchemaManifest,
        open_preflight: Option<&StoreOpenPreflight>,
    ) -> Result<Option<FileTransactionJournal>> {
        let Some(open_preflight) = open_preflight else {
            return self.read_transaction_journal_read_only();
        };
        let remap = |error: Error| Error::config("file_store_open_preflight", error.to_string());
        let journal = self.read_transaction_journal_read_only()?;
        let snapshot = self
            .read_store_snapshot_for_open_preflight(manifest, journal.as_ref())
            .map_err(remap)?;
        let Some(journal) = journal else {
            open_preflight.admit_snapshot(&snapshot, "file_store_open_preflight")?;
            return Ok(None);
        };
        let before = self
            .overlay_transaction_image_for_open_preflight(snapshot.clone(), &journal.before)
            .map_err(remap)?;
        open_preflight.admit_snapshot(&before, "file_store_open_preflight")?;
        let after = self
            .overlay_transaction_image_for_open_preflight(snapshot, &journal.after)
            .map_err(remap)?;
        open_preflight.admit_snapshot(&after, "file_store_open_preflight")?;
        Ok(Some(journal))
    }

    pub(super) fn read_store_snapshot_for_open_preflight(
        &self,
        manifest: &StoreSchemaManifest,
        journal: Option<&FileTransactionJournal>,
    ) -> Result<StoreSnapshot> {
        self.validate_open_preflight_physical_footprint(journal)?;
        let physical_entry_limit = self
            .capacity
            .kv_max_entries
            .saturating_add(self.journal_address_count(journal, None, None))
            .saturating_add(1);
        let mut json_docs = Vec::new();
        let mut json_bytes = 0_usize;
        for namespace in list_child_directory_names_bounded(
            &self.root.join("kv"),
            physical_entry_limit,
            "file_store_open_preflight",
        )? {
            for key in self.open_preflight_address_keys("kv", &namespace, "json", journal)? {
                if json_docs.len().saturating_add(1) > physical_entry_limit {
                    return Err(store_budget_error(format!(
                        "file open preflight physical JSON entries exceed {physical_entry_limit}"
                    )));
                }
                let remaining = self.capacity.snapshot_max_bytes.saturating_sub(json_bytes);
                let paths = self.json_paths(&namespace, &key)?;
                let Some(bytes) =
                    read_file_bounded(&paths.data_path, remaining, "file_store_open_preflight")?
                else {
                    continue;
                };
                let value = bm_core::compact_runtime::json::from_slice::<Value>(&bytes).map_err(
                    |error| Error::config("file_store_open_preflight", error.to_string()),
                )?;
                admit_store_json_document(&namespace, &key, &value, "file_store_open_preflight")?;
                json_bytes = json_bytes.checked_add(bytes.len()).ok_or_else(|| {
                    store_budget_error("file open preflight JSON byte count overflow")
                })?;
                json_docs.push(StoreSnapshotJsonDoc {
                    namespace: namespace.clone(),
                    key,
                    value,
                });
            }
        }
        let mut blobs = Vec::new();
        let mut blob_bytes = 0_usize;
        for namespace in list_child_directory_names_bounded(
            &self.root.join("blob"),
            physical_entry_limit,
            "file_store_open_preflight",
        )? {
            for key in self.open_preflight_address_keys("blob", &namespace, "bin", journal)? {
                if json_docs
                    .len()
                    .saturating_add(blobs.len())
                    .saturating_add(1)
                    > physical_entry_limit
                {
                    return Err(store_budget_error(format!(
                        "file open preflight physical entries exceed {physical_entry_limit}"
                    )));
                }
                let remaining = self.capacity.blob_max_bytes.saturating_sub(blob_bytes);
                let paths = self.blob_paths(&namespace, &key)?;
                let Some(value) =
                    read_file_bounded(&paths.data_path, remaining, "file_store_open_preflight")?
                else {
                    continue;
                };
                classify_store_blob_address(&namespace, &key, Some(&value))?;
                blob_bytes = blob_bytes.checked_add(value.len()).ok_or_else(|| {
                    store_budget_error("file open preflight blob byte count overflow")
                })?;
                blobs.push(StoreSnapshotBlob {
                    namespace: namespace.clone(),
                    key,
                    value,
                });
            }
        }
        let events = match journal.map(|journal| &journal.before.events) {
            Some(FileTransactionEventsImage::Append { prefix_len, .. }) => {
                read_events_jsonl_prefix_bounded(
                    &self.events_path(),
                    *prefix_len,
                    self.capacity,
                    self.capacity.snapshot_max_bytes.saturating_sub(json_bytes),
                    "file_store_open_preflight",
                )?
            }
            _ => self.read_events_unlocked_bounded(self.capacity, json_bytes)?,
        };
        Ok(StoreSnapshot::new(
            manifest.clone(),
            json_docs,
            blobs,
            events,
        ))
    }

    pub(super) fn validate_open_preflight_physical_footprint(
        &self,
        journal: Option<&FileTransactionJournal>,
    ) -> Result<()> {
        const ROOT_FILES: &[&str] = &[
            "manifest.json",
            TRANSACTION_LOCK_FILE,
            TRANSACTION_MARKER_FILE,
        ];
        const ROOT_DIRECTORIES: &[&str] = &["events", "kv", "blob", "snapshots"];
        for entry in read_directory_entries_strict_bounded(
            &self.root,
            self.capacity.kv_max_entries.saturating_add(16),
            "file_store_open_preflight",
        )? {
            let name = entry_name_utf8(&entry, "file_store_open_preflight")?;
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("file_store_open_preflight", error))?;
            if file_type.is_symlink() {
                return Err(Error::config(
                    "file_store_open_preflight",
                    format!("file store root contains symlink {name}"),
                ));
            }
            if file_type.is_file()
                && (ROOT_FILES.contains(&name.as_str()) || is_orphan_tmp_path(&entry.path()))
            {
                continue;
            }
            if file_type.is_dir() && ROOT_DIRECTORIES.contains(&name.as_str()) {
                continue;
            }
            return Err(Error::config(
                "file_store_open_preflight",
                format!("unsupported file store root entry {name}"),
            ));
        }
        if !self
            .root
            .join(TRANSACTION_LOCK_FILE)
            .try_exists()
            .map_err(|error| Error::io("file_store_open_preflight", error))?
        {
            return Err(Error::config(
                "file_store_open_preflight",
                "existing file store is missing its fixed lock owner",
            ));
        }
        self.validate_single_file_lane("events", "events.jsonl")?;
        self.validate_single_file_lane("snapshots", "")?;
        self.validate_addressed_lane("kv", "json", true, journal)?;
        self.validate_addressed_lane("blob", "bin", false, journal)
    }

    pub(super) fn validate_single_file_lane(&self, lane: &str, allowed_file: &str) -> Result<()> {
        let path = self.root.join(lane);
        for entry in read_directory_entries_strict_bounded(
            &path,
            self.capacity.kv_max_entries,
            "file_store_open_preflight",
        )? {
            let name = entry_name_utf8(&entry, "file_store_open_preflight")?;
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("file_store_open_preflight", error))?;
            if file_type.is_file() && (name == allowed_file || is_orphan_tmp_path(&entry.path())) {
                continue;
            }
            return Err(Error::config(
                "file_store_open_preflight",
                format!("unsupported {lane} lane entry {name}"),
            ));
        }
        Ok(())
    }

    pub(super) fn validate_addressed_lane(
        &self,
        lane: &str,
        data_extension: &str,
        json_lane: bool,
        journal: Option<&FileTransactionJournal>,
    ) -> Result<()> {
        let lane_root = self.root.join(lane);
        for namespace_entry in read_directory_entries_strict_bounded(
            &lane_root,
            self.capacity.kv_max_entries,
            "file_store_open_preflight",
        )? {
            let namespace = entry_name_utf8(&namespace_entry, "file_store_open_preflight")?;
            let file_type = namespace_entry
                .file_type()
                .map_err(|error| Error::io("file_store_open_preflight", error))?;
            if !file_type.is_dir() || file_type.is_symlink() {
                return Err(Error::config(
                    "file_store_open_preflight",
                    format!("{lane} lane contains non-directory namespace {namespace}"),
                ));
            }
            if json_lane {
                admit_store_json_address(
                    &namespace,
                    "__file_open_preflight_namespace__",
                    "file_store_open_preflight",
                )?;
            } else {
                match classify_store_blob_address(
                    &namespace,
                    "__file_open_preflight_namespace__",
                    None,
                )? {
                    StoreAddressAdmission::Active(_) => {}
                    StoreAddressAdmission::ForbiddenLegacy(kind) => {
                        return Err(Error::config(
                            "file_store_open_preflight",
                            format!("forbidden legacy blob namespace {namespace} ({kind:?})"),
                        ));
                    }
                    StoreAddressAdmission::Unknown => {
                        return Err(Error::config(
                            "file_store_open_preflight",
                            format!("unsupported blob namespace {namespace}"),
                        ));
                    }
                }
            }
            self.validate_addressed_namespace_footprint(
                lane,
                &namespace,
                data_extension,
                &namespace_entry.path(),
                journal,
            )?;
        }
        Ok(())
    }

    pub(super) fn validate_addressed_namespace_footprint(
        &self,
        lane: &str,
        namespace: &str,
        data_extension: &str,
        namespace_root: &Path,
        journal: Option<&FileTransactionJournal>,
    ) -> Result<()> {
        let touched_count = self.journal_address_count(journal, Some(lane), Some(namespace));
        let physical_key_limit = self.capacity.kv_max_entries.saturating_add(touched_count);
        let physical_entry_limit = physical_key_limit.saturating_add(1);
        for entry in read_directory_entries_strict_bounded(
            namespace_root,
            physical_entry_limit.saturating_add(2),
            "file_store_open_preflight",
        )? {
            let name = entry_name_utf8(&entry, "file_store_open_preflight")?;
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("file_store_open_preflight", error))?;
            if file_type.is_file() && is_orphan_tmp_path(&entry.path()) {
                continue;
            }
            if file_type.is_dir()
                && matches!(
                    name.as_str(),
                    FILE_ADDRESSING_INDEX_DIR | FILE_ADDRESSING_DATA_DIR
                )
            {
                continue;
            }
            return Err(Error::config(
                "file_store_open_preflight",
                format!("unsupported physical address entry {lane}/{namespace}/{name}"),
            ));
        }

        let indexes = self.collect_addressed_files(
            &namespace_root.join(FILE_ADDRESSING_INDEX_DIR),
            "json",
            physical_key_limit,
            physical_entry_limit,
        )?;
        let data = self.collect_addressed_files(
            &namespace_root.join(FILE_ADDRESSING_DATA_DIR),
            data_extension,
            physical_key_limit,
            physical_entry_limit,
        )?;
        let mut touched_digests = BTreeSet::new();
        if let Some(journal) = journal {
            let entries = if lane == "kv" {
                journal
                    .before
                    .json
                    .iter()
                    .chain(journal.after.json.iter())
                    .map(|entry| (entry.namespace.as_str(), entry.key.as_str()))
                    .collect::<Vec<_>>()
            } else {
                journal
                    .before
                    .blobs
                    .iter()
                    .chain(journal.after.blobs.iter())
                    .map(|entry| (entry.namespace.as_str(), entry.key.as_str()))
                    .collect::<Vec<_>>()
            };
            for (_, key) in entries
                .into_iter()
                .filter(|(entry_namespace, _)| *entry_namespace == namespace)
            {
                let paths = self.physical_key_paths_at_root(
                    &self.root,
                    lane,
                    namespace,
                    key,
                    data_extension,
                )?;
                let digest = paths
                    .data_path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| {
                        Error::config(
                            "file_store_open_preflight",
                            format!(
                                "physical address digest is invalid for {lane}/{namespace}/{key}"
                            ),
                        )
                    })?;
                touched_digests.insert(digest.to_string());
            }
        }
        let index_digests = indexes.keys().cloned().collect_btree_set();
        let data_digests = data.keys().cloned().collect_btree_set();
        if !index_digests
            .symmetric_difference(&data_digests)
            .all(|digest| touched_digests.contains(digest))
        {
            return Err(Error::config(
                "file_store_open_preflight",
                format!("unpaired physical address in {lane}/{namespace}"),
            ));
        }
        for (digest, index_path) in indexes {
            let key = self
                .read_key_index(&index_path, "file_store_open_preflight")?
                .ok_or_else(|| {
                    Error::config(
                        "file_store_open_preflight",
                        "physical key index disappeared during preflight",
                    )
                })?;
            let expected =
                self.physical_key_paths_at_root(&self.root, lane, namespace, &key, data_extension)?;
            let data_path = data.get(&digest);
            if expected.index_path != index_path
                || data_path.is_some_and(|data_path| expected.data_path != *data_path)
                || (data_path.is_none() && !touched_digests.contains(&digest))
            {
                return Err(Error::config(
                    "file_store_open_preflight",
                    format!("physical address does not match indexed key {lane}/{namespace}/{key}"),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn collect_addressed_files(
        &self,
        root: &Path,
        extension: &str,
        max_keys: usize,
        max_entries: usize,
    ) -> Result<BTreeMap<String, PathBuf>> {
        let mut files = BTreeMap::new();
        for shard_entry in read_directory_entries_strict_bounded(
            root,
            max_entries.min(256),
            "file_store_open_preflight",
        )? {
            let shard = entry_name_utf8(&shard_entry, "file_store_open_preflight")?;
            let file_type = shard_entry
                .file_type()
                .map_err(|error| Error::io("file_store_open_preflight", error))?;
            if !file_type.is_dir()
                || file_type.is_symlink()
                || shard.len() != 2
                || !shard
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(Error::config(
                    "file_store_open_preflight",
                    format!("invalid physical address shard {shard}"),
                ));
            }
            let file_entries = read_directory_entries_strict_bounded(
                &shard_entry.path(),
                max_entries,
                "file_store_open_preflight",
            )?;
            if files.len().saturating_add(file_entries.len()) > max_entries {
                return Err(store_budget_error(format!(
                    "file_store_open_preflight physical address entries exceed {max_entries}"
                )));
            }
            for file_entry in file_entries {
                let path = file_entry.path();
                let name = entry_name_utf8(&file_entry, "file_store_open_preflight")?;
                let file_type = file_entry
                    .file_type()
                    .map_err(|error| Error::io("file_store_open_preflight", error))?;
                if file_type.is_file() && is_orphan_tmp_path(&path) {
                    continue;
                }
                let digest = path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| {
                        Error::config(
                            "file_store_open_preflight",
                            format!("invalid physical address file {name}"),
                        )
                    })?;
                if !file_type.is_file()
                    || file_type.is_symlink()
                    || path.extension().and_then(|value| value.to_str()) != Some(extension)
                    || digest.len() != self.path_budget.physical_key_digest_hex_chars
                    || !digest
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                    || !digest.starts_with(&shard)
                    || files.insert(digest.to_string(), path).is_some()
                    || files.len() > max_keys
                {
                    return Err(Error::config(
                        "file_store_open_preflight",
                        format!("invalid or duplicate physical address file {name}"),
                    ));
                }
            }
        }
        Ok(files)
    }

    pub(super) fn open_preflight_address_keys(
        &self,
        lane: &str,
        namespace: &str,
        data_extension: &str,
        journal: Option<&FileTransactionJournal>,
    ) -> Result<BTreeSet<String>> {
        let namespace_root = self.root.join(lane).join(namespace);
        let touched_count = self.journal_address_count(journal, Some(lane), Some(namespace));
        let physical_key_limit = self.capacity.kv_max_entries.saturating_add(touched_count);
        let indexes = self.collect_addressed_files(
            &namespace_root.join(FILE_ADDRESSING_INDEX_DIR),
            "json",
            physical_key_limit,
            physical_key_limit.saturating_add(1),
        )?;
        let mut keys = indexes
            .values()
            .map(|path| {
                self.read_key_index(path, "file_store_open_preflight")?
                    .ok_or_else(|| {
                        Error::config(
                            "file_store_open_preflight",
                            "physical key index disappeared during snapshot admission",
                        )
                    })
            })
            .try_collect_btree_set()?;
        if let Some(journal) = journal {
            if lane == "kv" {
                keys.extend(
                    journal
                        .before
                        .json
                        .iter()
                        .chain(journal.after.json.iter())
                        .filter(|entry| entry.namespace == namespace)
                        .map(|entry| entry.key.clone()),
                );
            } else {
                keys.extend(
                    journal
                        .before
                        .blobs
                        .iter()
                        .chain(journal.after.blobs.iter())
                        .filter(|entry| entry.namespace == namespace)
                        .map(|entry| entry.key.clone()),
                );
            }
        }
        for key in &keys {
            self.physical_key_paths_at_root(&self.root, lane, namespace, key, data_extension)?;
        }
        Ok(keys)
    }

    pub(super) fn journal_address_count(
        &self,
        journal: Option<&FileTransactionJournal>,
        lane: Option<&str>,
        namespace: Option<&str>,
    ) -> usize {
        let Some(journal) = journal else {
            return 0;
        };
        let mut addresses = BTreeSet::new();
        if lane.is_none() || lane == Some("kv") {
            addresses.extend(
                journal
                    .before
                    .json
                    .iter()
                    .chain(journal.after.json.iter())
                    .filter(|entry| namespace.is_none_or(|value| entry.namespace == value))
                    .map(|entry| ("kv", entry.namespace.as_str(), entry.key.as_str())),
            );
        }
        if lane.is_none() || lane == Some("blob") {
            addresses.extend(
                journal
                    .before
                    .blobs
                    .iter()
                    .chain(journal.after.blobs.iter())
                    .filter(|entry| namespace.is_none_or(|value| entry.namespace == value))
                    .map(|entry| ("blob", entry.namespace.as_str(), entry.key.as_str())),
            );
        }
        addresses.len()
    }

    pub(super) fn overlay_transaction_image_for_open_preflight(
        &self,
        snapshot: StoreSnapshot,
        image: &FileTransactionImage,
    ) -> Result<StoreSnapshot> {
        let mut json = snapshot
            .json_docs
            .into_iter()
            .map(|doc| ((doc.namespace, doc.key), doc.value))
            .collect_btree_map();
        for entry in &image.json {
            let address = (entry.namespace.clone(), entry.key.clone());
            match &entry.value {
                Some(value) => {
                    json.insert(address, value.clone());
                }
                None => {
                    json.remove(&address);
                }
            }
        }

        let mut blobs = snapshot
            .blobs
            .into_iter()
            .map(|blob| ((blob.namespace, blob.key), blob.value))
            .collect_btree_map();
        for entry in &image.blobs {
            let address = (entry.namespace.clone(), entry.key.clone());
            match &entry.value {
                Some(value) => {
                    blobs.insert(address, value.clone());
                }
                None => {
                    blobs.remove(&address);
                }
            }
        }

        let events = match &image.events {
            FileTransactionEventsImage::Append {
                prefix_len: _,
                events,
            } => {
                let mut prefix = snapshot.events.clone();
                prefix.extend(events.iter().cloned());
                prefix
            }
            FileTransactionEventsImage::Replace { events } => events.clone(),
        };
        if events.len() > self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "file open preflight event items {} exceed {}",
                events.len(),
                self.capacity.event_log_max_items
            )));
        }
        for event in &events {
            enforce_event_key_budget(self.capacity, event, "file_store_open_preflight")?;
        }

        Ok(StoreSnapshot::new(
            snapshot.schema_manifest,
            json.into_iter()
                .map(|((namespace, key), value)| StoreSnapshotJsonDoc {
                    namespace,
                    key,
                    value,
                })
                .collect(),
            blobs
                .into_iter()
                .map(|((namespace, key), value)| StoreSnapshotBlob {
                    namespace,
                    key,
                    value,
                })
                .collect(),
            events,
        ))
    }

    pub(super) fn transaction_marker_path(&self) -> PathBuf {
        self.root.join(TRANSACTION_MARKER_FILE)
    }

    pub(super) fn recover_transaction_if_needed(&self) -> Result<()> {
        let journal = self.read_transaction_journal_read_only()?;
        self.recover_validated_transaction(journal)
    }

    pub(super) fn recover_validated_transaction(
        &self,
        journal: Option<FileTransactionJournal>,
    ) -> Result<()> {
        let Some(journal) = journal else {
            return Ok(());
        };
        let image = match journal.state {
            FileTransactionJournalState::Prepared => &journal.before,
            FileTransactionJournalState::Committed => &journal.after,
        };
        self.restore_transaction_image(image)?;
        self.remove_transaction_journal("file_store_transaction_recovery")
    }

    pub(super) fn read_transaction_journal_read_only(
        &self,
    ) -> Result<Option<FileTransactionJournal>> {
        let path = self.transaction_marker_path();
        let Some(bytes) = read_file_bounded(
            &path,
            self.capacity
                .import_max_bytes
                .saturating_add(self.capacity.blob_max_bytes.saturating_mul(3)),
            "file_store_transaction_recovery",
        )?
        else {
            return Ok(None);
        };
        let journal: FileTransactionJournal = bm_core::compact_runtime::json::from_slice(&bytes)
            .map_err(|error| {
                let stage = if has_complete_journal_shape(&bytes) {
                    TRANSACTION_REPAIR_REQUIRED_STAGE
                } else {
                    "store_transaction_recovery_required"
                };
                Error::config(
                    stage,
                    format!("file transaction journal is not recoverable: {error}"),
                )
            })?;
        if journal.schema_version != 2 {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                format!(
                    "unsupported file transaction journal schema {}",
                    journal.schema_version
                ),
            ));
        }
        journal.verify_checksum()?;
        journal.validate_image_address_contract()?;
        Ok(Some(journal))
    }

    pub(super) fn transaction_image(
        state: &BackendTransactionState,
        read_set: &crate::store_internal::transaction::StoreTransactionReadSet,
        events: FileTransactionEventsImage,
    ) -> FileTransactionImage {
        FileTransactionImage {
            json: read_set
                .json
                .iter()
                .map(|(namespace, key)| FileTransactionJsonValue {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: state.json.get(&(namespace.clone(), key.clone())).cloned(),
                })
                .collect(),
            blobs: read_set
                .blobs
                .iter()
                .map(|(namespace, key)| FileTransactionBlobValue {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: state.blobs.get(&(namespace.clone(), key.clone())).cloned(),
                })
                .collect(),
            events,
        }
    }

    pub(super) fn restore_transaction_image(&self, image: &FileTransactionImage) -> Result<()> {
        for entry in &image.json {
            match &entry.value {
                Some(value) => {
                    let paths = self.json_paths(&entry.namespace, &entry.key)?;
                    self.write_key_index(
                        &paths.index_path,
                        &entry.key,
                        "file_store_transaction_recovery",
                    )?;
                    self.maybe_crash_for_recovery_contract("after_json_index_before_data", false);
                    let bytes =
                        bm_core::compact_runtime::json::to_vec_pretty(value).map_err(|error| {
                            Error::config("file_store_transaction_recovery", error.to_string())
                        })?;
                    atomic_write(
                        &paths.data_path,
                        &bytes,
                        self.fsync,
                        "file_store_transaction_recovery",
                    )?;
                }
                None => {
                    let paths = self.json_paths(&entry.namespace, &entry.key)?;
                    remove_file_if_exists(&paths.data_path, "file_store_transaction_recovery")?;
                    self.maybe_crash_for_recovery_contract(
                        "after_json_data_delete_before_index",
                        false,
                    );
                    remove_file_if_exists(&paths.index_path, "file_store_transaction_recovery")?;
                    remove_file_if_exists(&paths.legacy_path, "file_store_transaction_recovery")?;
                }
            }
        }
        for entry in &image.blobs {
            match &entry.value {
                Some(value) => {
                    let paths = self.blob_paths(&entry.namespace, &entry.key)?;
                    self.write_key_index(
                        &paths.index_path,
                        &entry.key,
                        "file_store_transaction_recovery",
                    )?;
                    atomic_write(
                        &paths.data_path,
                        value,
                        self.fsync,
                        "file_store_transaction_recovery",
                    )?;
                }
                None => {
                    let paths = self.blob_paths(&entry.namespace, &entry.key)?;
                    remove_file_if_exists(&paths.data_path, "file_store_transaction_recovery")?;
                    remove_file_if_exists(&paths.index_path, "file_store_transaction_recovery")?;
                    remove_file_if_exists(&paths.legacy_path, "file_store_transaction_recovery")?;
                }
            }
        }
        match &image.events {
            FileTransactionEventsImage::Append { prefix_len, events } => {
                let events_path = self.events_path();
                let mut events_file = OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&events_path)
                    .map_err(|error| Error::io("file_store_transaction_recovery", error))?;
                events_file
                    .set_len(*prefix_len)
                    .map_err(|error| Error::io("file_store_transaction_recovery", error))?;
                events_file
                    .seek(SeekFrom::End(0))
                    .map_err(|error| Error::io("file_store_transaction_recovery", error))?;
                drop(events_file);
                for event in events {
                    self.append_event_unchecked(event)?;
                }
            }
            FileTransactionEventsImage::Replace { events } => {
                let bytes = events_jsonl_bytes(events)?;
                atomic_write(
                    &self.events_path(),
                    &bytes,
                    self.fsync,
                    "file_store_transaction_recovery",
                )?;
            }
        }
        self.sync_root("file_store_transaction_recovery")
    }

    pub(super) fn write_transaction_journal(&self, journal: &FileTransactionJournal) -> Result<()> {
        let bytes = bm_core::compact_runtime::json::to_vec(journal)
            .map_err(|error| Error::config("file_store_transaction", error.to_string()))?;
        atomic_write(
            &self.transaction_marker_path(),
            &bytes,
            self.fsync,
            "file_store_transaction",
        )?;
        self.sync_root("file_store_transaction")
    }

    pub(super) fn sync_root(&self, stage: &'static str) -> Result<()> {
        sync_directory(&self.root, self.fsync, stage)
    }

    pub(super) fn remove_transaction_journal(&self, stage: &'static str) -> Result<()> {
        durability_trace("journal_remove");
        remove_file_if_exists(&self.transaction_marker_path(), stage)?;
        self.sync_root(stage)
    }

    pub(super) fn maybe_crash_for_recovery_contract(
        &self,
        _point: &str,
        _contains_operation_pair: bool,
    ) {
        #[cfg(feature = "nonproduction-replay-harness")]
        if std::env::var_os("BM_FILE_TRANSACTION_RECOVERY_WORKER").as_deref()
            == Some(std::ffi::OsStr::new("1"))
            && std::env::var_os("BM_FILE_TRANSACTION_CRASH_POINT").as_deref()
                == Some(std::ffi::OsStr::new(_point))
            && (std::env::var_os("BM_FILE_TRANSACTION_CRASH_REQUIRES_OPERATION_PAIR").is_none()
                || _contains_operation_pair)
        {
            std::process::exit(86);
        }
    }

    pub(super) fn maybe_pause_for_recovery_contract(&self, _point: &str) {
        #[cfg(feature = "nonproduction-replay-harness")]
        if std::env::var_os("BM_FILE_TRANSACTION_PAUSE_POINT").as_deref()
            == Some(std::ffi::OsStr::new(_point))
        {
            let ready = std::env::var_os("BM_FILE_TRANSACTION_PAUSE_READY")
                .map(PathBuf::from)
                .expect("transaction pause ready path");
            let release = std::env::var_os("BM_FILE_TRANSACTION_PAUSE_RELEASE")
                .map(PathBuf::from)
                .expect("transaction pause release path");
            fs::write(&ready, b"ready").expect("write transaction pause marker");
            while !release.exists() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    pub(super) fn repair_orphan_tmp_files(
        &self,
        policy: StoreRepairPolicy,
    ) -> Result<StoreRepairReport> {
        let mut findings = Vec::new();
        collect_tmp_files(&self.root, &mut findings)?;
        if findings.is_empty() {
            return Ok(StoreRepairReport::clean());
        }
        match policy {
            StoreRepairPolicy::ReportOnly => Ok(StoreRepairReport::report_only(format!(
                "orphan tmp files: {}",
                findings.join(", ")
            ))),
            StoreRepairPolicy::RepairSafe => {
                for finding in &findings {
                    fs::remove_file(finding)
                        .map_err(|error| Error::io("file_store_repair", error))?;
                }
                Ok(StoreRepairReport {
                    checked: true,
                    repaired: true,
                    findings,
                })
            }
        }
    }

    pub(super) fn open_or_create_manifest(
        &self,
        config: &StoreBackendConfig,
    ) -> Result<StoreSchemaManifest> {
        let path = self.root.join("manifest.json");
        let now_secs = current_unix_secs();
        if path.exists() {
            self.validate_existing_manifest_read_only(config)?
                .ok_or_else(|| {
                    Error::config(
                        "file_store_manifest",
                        "existing manifest disappeared before open completed",
                    )
                })
        } else {
            self.ensure_missing_manifest_store_is_empty()?;
            let manifest = StoreSchemaManifest::new(config.backend, config.profile, now_secs);
            self.write_json_file(
                &path,
                &bm_core::compact_runtime::json::to_vec_pretty(&manifest)
                    .map_err(|error| Error::config("file_store_manifest", error.to_string()))?,
            )?;
            Ok(manifest)
        }
    }

    pub(super) fn json_paths(&self, namespace: &str, key: &str) -> Result<PhysicalKeyPaths> {
        self.json_paths_at_root(&self.root, namespace, key)
    }

    pub(super) fn json_paths_at_root(
        &self,
        root: &Path,
        namespace: &str,
        key: &str,
    ) -> Result<PhysicalKeyPaths> {
        self.physical_key_paths_at_root(root, "kv", namespace, key, "json")
    }

    pub(super) fn blob_paths(&self, namespace: &str, key: &str) -> Result<PhysicalKeyPaths> {
        self.blob_paths_at_root(&self.root, namespace, key)
    }

    pub(super) fn blob_paths_at_root(
        &self,
        root: &Path,
        namespace: &str,
        key: &str,
    ) -> Result<PhysicalKeyPaths> {
        self.physical_key_paths_at_root(root, "blob", namespace, key, "bin")
    }

    pub(super) fn physical_key_paths_at_root(
        &self,
        root: &Path,
        lane: &str,
        namespace: &str,
        key: &str,
        extension: &str,
    ) -> Result<PhysicalKeyPaths> {
        enforce_logical_key_budget(self.capacity, namespace, key, "file_store_addressing")?;
        self.validate_addressing_budget(extension, "file_store_addressing")?;
        let digest = physical_key_digest(
            lane,
            namespace,
            key,
            self.path_budget.physical_key_digest_hex_chars,
        );
        let shard = &digest[..2];
        let data_file_name = format!("{digest}.{extension}");
        let index_file_name = format!("{digest}.json");

        self.validate_directory_component(lane, "file_store_addressing")?;
        self.validate_directory_component(namespace, "file_store_addressing")?;
        self.validate_directory_component(FILE_ADDRESSING_DATA_DIR, "file_store_addressing")?;
        self.validate_directory_component(FILE_ADDRESSING_INDEX_DIR, "file_store_addressing")?;
        self.validate_directory_component(shard, "file_store_addressing")?;
        self.validate_file_name(&data_file_name, "file_store_addressing")?;
        self.validate_file_name(&index_file_name, "file_store_addressing")?;
        self.validate_relative_path(
            &format!("{lane}/{namespace}/{FILE_ADDRESSING_DATA_DIR}/{shard}/{data_file_name}"),
            "file_store_addressing",
        )?;
        self.validate_relative_path(
            &format!("{lane}/{namespace}/{FILE_ADDRESSING_INDEX_DIR}/{shard}/{index_file_name}"),
            "file_store_addressing",
        )?;

        Ok(PhysicalKeyPaths {
            data_path: root
                .join(lane)
                .join(namespace)
                .join(FILE_ADDRESSING_DATA_DIR)
                .join(shard)
                .join(data_file_name),
            index_path: root
                .join(lane)
                .join(namespace)
                .join(FILE_ADDRESSING_INDEX_DIR)
                .join(shard)
                .join(index_file_name),
            legacy_path: root.join(lane).join(namespace).join(format!(
                "{}.{}",
                hex_encode(key.as_bytes()),
                extension
            )),
        })
    }

    pub(super) fn events_path(&self) -> PathBuf {
        self.root.join("events").join("events.jsonl")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn json_dir(&self, namespace: &str) -> PathBuf {
        self.root.join("kv").join(namespace)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn blob_dir(&self, namespace: &str) -> PathBuf {
        self.root.join("blob").join(namespace)
    }

    pub(super) fn write_json_file(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        atomic_write(path, bytes, self.fsync, "file_store_write")
    }

    pub(super) fn validate_addressing_budget(
        &self,
        extension: &str,
        stage: &'static str,
    ) -> Result<()> {
        let digest_chars = self.path_budget.physical_key_digest_hex_chars;
        if !(MIN_PHYSICAL_DIGEST_HEX_CHARS..=MAX_PHYSICAL_DIGEST_HEX_CHARS).contains(&digest_chars)
        {
            return Err(Error::config(
                stage,
                format!(
                    "physical key digest hex chars {digest_chars} outside {MIN_PHYSICAL_DIGEST_HEX_CHARS}..={MAX_PHYSICAL_DIGEST_HEX_CHARS}"
                ),
            ));
        }
        let max_data_file_len = digest_chars + 1 + extension.len();
        let max_index_file_len = digest_chars + 1 + "json".len();
        if max_data_file_len > self.path_budget.max_file_name_bytes
            || max_index_file_len > self.path_budget.max_file_name_bytes
        {
            return Err(Error::config(
                stage,
                format!(
                    "physical key digest length exceeds file name budget {}",
                    self.path_budget.max_file_name_bytes
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn validate_directory_component(
        &self,
        value: &str,
        stage: &'static str,
    ) -> Result<()> {
        if value.is_empty() || value.contains('/') || value.contains('\\') {
            return Err(Error::config(
                stage,
                format!("invalid file store directory component {value:?}"),
            ));
        }
        if value.len() > self.path_budget.max_directory_name_bytes {
            return Err(Error::config(
                stage,
                format!(
                    "directory component {value:?} exceeds {} bytes",
                    self.path_budget.max_directory_name_bytes
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn validate_file_name(&self, value: &str, stage: &'static str) -> Result<()> {
        if value.is_empty() || value.contains('/') || value.contains('\\') {
            return Err(Error::config(
                stage,
                format!("invalid file store file name {value:?}"),
            ));
        }
        if value.len() > self.path_budget.max_file_name_bytes {
            return Err(Error::config(
                stage,
                format!(
                    "file name {value:?} exceeds {} bytes",
                    self.path_budget.max_file_name_bytes
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn validate_relative_path(&self, value: &str, stage: &'static str) -> Result<()> {
        if value.len() > self.path_budget.max_relative_path_bytes {
            return Err(Error::config(
                stage,
                format!(
                    "relative file store path exceeds {} bytes",
                    self.path_budget.max_relative_path_bytes
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn write_key_index(
        &self,
        path: &Path,
        key: &str,
        stage: &'static str,
    ) -> Result<()> {
        let value = FileKeyIndex {
            addressing_version: FILE_ADDRESSING_VERSION,
            key: key.to_string(),
        };
        let bytes = bm_core::compact_runtime::json::to_vec_pretty(&value)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        atomic_write(path, &bytes, self.fsync, stage)
    }

    pub(super) fn read_key_index(
        &self,
        path: &Path,
        stage: &'static str,
    ) -> Result<Option<String>> {
        let Some(bytes) = read_file_bounded(
            path,
            self.capacity.logical_key_max_bytes.saturating_add(1024),
            stage,
        )?
        else {
            return Ok(None);
        };
        let value: FileKeyIndex = bm_core::compact_runtime::json::from_slice(&bytes)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        if value.addressing_version != FILE_ADDRESSING_VERSION {
            return Err(Error::config(
                stage,
                format!(
                    "unsupported file store key index version {}",
                    value.addressing_version
                ),
            ));
        }
        Ok(Some(value.key))
    }

    pub(super) fn require_key_index_matches(
        &self,
        path: &Path,
        key: &str,
        stage: &'static str,
    ) -> Result<()> {
        let Some(existing) = self.read_key_index(path, stage)? else {
            return Err(Error::config(
                stage,
                "file store physical data is missing key index",
            ));
        };
        if existing != key {
            return Err(Error::config(
                stage,
                "file store physical key collision detected",
            ));
        }
        Ok(())
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(super) fn ensure_key_index_available(
        &self,
        paths: &PhysicalKeyPaths,
        key: &str,
        stage: &'static str,
    ) -> Result<()> {
        if let Some(existing) = self.read_key_index(&paths.index_path, stage)? {
            if existing != key {
                return Err(Error::config(
                    stage,
                    "file store physical key collision detected",
                ));
            }
            return Ok(());
        }
        if paths.data_path.exists() {
            return Err(Error::config(
                stage,
                "file store physical data is missing key index",
            ));
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn validate_v2_pair_for_delete(
        &self,
        paths: &PhysicalKeyPaths,
        key: &str,
        stage: &'static str,
    ) -> Result<()> {
        let data_exists = paths.data_path.exists();
        let index = self.read_key_index(&paths.index_path, stage)?;
        match (data_exists, index) {
            (true, Some(existing)) if existing == key => Ok(()),
            (true, Some(_)) => Err(Error::config(
                stage,
                "file store physical key collision detected",
            )),
            (true, None) => Err(Error::config(
                stage,
                "file store physical data is missing key index",
            )),
            (false, Some(_)) => Err(Error::config(
                stage,
                "file store key index has missing physical data",
            )),
            (false, None) => Ok(()),
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn write_json_value_at_root(
        &self,
        root: &Path,
        namespace: &str,
        key: &str,
        value: &Value,
        stage: &'static str,
    ) -> Result<()> {
        let paths = self.json_paths_at_root(root, namespace, key)?;
        self.ensure_key_index_available(&paths, key, stage)?;
        self.write_key_index(&paths.index_path, key, stage)?;
        let bytes = bm_core::compact_runtime::json::to_vec_pretty(value)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        atomic_write(&paths.data_path, &bytes, self.fsync, stage)
    }
}
