#![allow(unused_imports)]
use super::*;

impl FileStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn write_blob_at_root(
        &self,
        root: &Path,
        namespace: &str,
        key: &str,
        value: &[u8],
        stage: &'static str,
    ) -> Result<()> {
        let paths = self.blob_paths_at_root(root, namespace, key)?;
        self.ensure_key_index_available(&paths, key, stage)?;
        self.write_key_index(&paths.index_path, key, stage)?;
        atomic_write(&paths.data_path, value, self.fsync, stage)
    }

    pub(super) fn list_keys(
        &self,
        lane: &str,
        namespace: &str,
        extension: &str,
    ) -> Result<Vec<String>> {
        let base = self.root.join(lane).join(namespace);
        let mut out = BTreeSet::new();
        for key in self.list_indexed_keys(lane, namespace, &base, extension)? {
            out.insert(key);
        }
        for key in self.list_legacy_encoded_keys(base, extension)? {
            out.insert(key);
        }
        Ok(out.into_iter().collect())
    }

    pub(super) fn list_indexed_keys(
        &self,
        lane: &str,
        namespace: &str,
        base: &Path,
        extension: &str,
    ) -> Result<Vec<String>> {
        let index_base = base.join(FILE_ADDRESSING_INDEX_DIR);
        let data_base = base.join(FILE_ADDRESSING_DATA_DIR);
        let shards = match fs::read_dir(&index_base) {
            Ok(shards) => shards,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io("file_store_list", error)),
        };
        let mut out = Vec::new();
        for shard in shards {
            let shard = shard.map_err(|error| Error::io("file_store_list", error))?;
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Some(shard_name) = shard_path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            let entries =
                fs::read_dir(&shard_path).map_err(|error| Error::io("file_store_list", error))?;
            for entry in entries {
                let entry = entry.map_err(|error| Error::io("file_store_list", error))?;
                let path = entry.path();
                if path.extension().and_then(|value| value.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                    continue;
                };
                let data_path = data_base
                    .join(shard_name)
                    .join(format!("{stem}.{extension}"));
                if !data_path.is_file() {
                    return Err(Error::config(
                        "file_store_list",
                        "file store key index has missing physical data",
                    ));
                }
                if let Some(key) = self.read_key_index(&path, "file_store_list")? {
                    let expected = self
                        .physical_key_paths_at_root(&self.root, lane, namespace, &key, extension)?;
                    if expected.index_path != path || expected.data_path != data_path {
                        return Err(Error::config(
                            "file_store_list",
                            "file store physical key index does not match logical key",
                        ));
                    }
                    out.push(key);
                }
            }
        }
        out.compact_sort();
        Ok(out)
    }

    pub(super) fn list_legacy_encoded_keys(
        &self,
        base: PathBuf,
        extension: &str,
    ) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&base) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io("file_store_list", error)),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| Error::io("file_store_list", error))?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some(extension) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            if let Some(decoded) = hex_decode_to_string(stem) {
                out.push(decoded);
            }
        }
        out.compact_sort();
        Ok(out)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn ensure_can_append_event(&self, event: &MemoryStoreEvent) -> Result<()> {
        enforce_event_key_budget(self.capacity, event, "store_event_log")?;
        let events = self.read_events_unlocked()?;
        if events
            .iter()
            .any(|existing| existing.event_id == event.event_id)
        {
            return Err(Error::config(
                "store_event_log",
                format!("duplicate event id {}", event.event_id),
            ));
        }
        if events.len() >= self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                events.len().saturating_add(1),
                self.capacity.event_log_max_items
            )));
        }
        Ok(())
    }

    pub(super) fn json_entry_count(&self) -> Result<usize> {
        let mut count = 0usize;
        for namespace in list_child_directory_names(&self.root.join("kv"), "file_store_json_quota")?
        {
            count = count.saturating_add(self.list_json_keys_unlocked(&namespace)?.len());
        }
        Ok(count)
    }

    pub(super) fn blob_total_bytes(&self) -> Result<usize> {
        let mut total = 0usize;
        for namespace in
            list_child_directory_names(&self.root.join("blob"), "file_store_blob_quota")?
        {
            for key in self.list_blob_keys_unlocked(&namespace)? {
                if let Some(bytes) = self.blob_value_len_unlocked(&namespace, &key)? {
                    total = total
                        .checked_add(bytes)
                        .ok_or_else(|| store_budget_error("file store blob byte count overflow"))?;
                }
            }
        }
        Ok(total)
    }

    pub(super) fn blob_entry_count(&self) -> Result<usize> {
        let mut count = 0_usize;
        for namespace in
            list_child_directory_names(&self.root.join("blob"), "file_store_blob_quota")?
        {
            count = count.saturating_add(self.list_blob_keys_unlocked(&namespace)?.len());
        }
        Ok(count)
    }

    pub(super) fn blob_value_len_unlocked(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<usize>> {
        let paths = self.blob_paths(namespace, key)?;
        match fs::metadata(&paths.data_path) {
            Ok(metadata) => {
                self.require_key_index_matches(&paths.index_path, key, "file_store_blob_quota")?;
                usize::try_from(metadata.len())
                    .map(Some)
                    .map_err(|_| store_budget_error("blob length exceeds platform address space"))
            }
            Err(error) if is_not_found_or_invalid_filename(&error) => {
                if self
                    .read_key_index(&paths.index_path, "file_store_blob_quota")?
                    .is_some()
                {
                    return Err(Error::config(
                        "file_store_blob_quota",
                        "file store key index has missing physical data",
                    ));
                }
                match fs::metadata(&paths.legacy_path) {
                    Ok(metadata) => usize::try_from(metadata.len()).map(Some).map_err(|_| {
                        store_budget_error("blob length exceeds platform address space")
                    }),
                    Err(error) if is_not_found_or_invalid_filename(&error) => Ok(None),
                    Err(error) => Err(Error::io("file_store_blob_quota", error)),
                }
            }
            Err(error) => Err(Error::io("file_store_blob_quota", error)),
        }
    }

    pub(super) fn transaction_event_usage(
        &self,
        request: &StoreTransactionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<(usize, BTreeSet<String>, u64)> {
        let event_ids = request
            .mutations
            .iter()
            .filter_map(crate::store_internal::transaction::mutation_event_id)
            .collect_btree_set();
        let path = self.events_path();
        let prefix_len = match fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(Error::io("memory_write_transaction", error)),
        };
        let events = read_events_jsonl_bounded(
            &path,
            capacity,
            capacity.snapshot_max_bytes,
            "memory_write_transaction",
        )?;
        let mut existing = BTreeSet::new();
        if !event_ids.is_empty() {
            for event in &events {
                if event_ids.contains(event.event_id.as_str()) {
                    existing.insert(event.event_id.clone());
                }
            }
        }
        Ok((events.len(), existing, prefix_len))
    }

    pub(super) fn load_transaction_context(
        &self,
        request: &StoreTransactionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<(StoreTransactionContext, u64)> {
        let mut touched = BackendTransactionState::default();
        let mut json_bytes = 0_usize;
        for (namespace, key) in &request.read_set().json {
            let remaining = capacity.snapshot_max_bytes.saturating_sub(json_bytes);
            if let Some((value, bytes)) =
                self.get_json_value_unlocked_bounded(namespace, key, remaining)?
            {
                json_bytes = json_bytes.checked_add(bytes).ok_or_else(|| {
                    store_budget_error("transaction touched JSON byte count overflow")
                })?;
                touched.json.insert((namespace.clone(), key.clone()), value);
            }
        }
        for (namespace, prefix) in &request.read_set().json_prefixes {
            for key in self.list_json_keys_unlocked(namespace)? {
                if !key.starts_with(prefix)
                    || touched.json.contains_key(&(namespace.clone(), key.clone()))
                {
                    continue;
                }
                let remaining = capacity.snapshot_max_bytes.saturating_sub(json_bytes);
                if let Some((value, bytes)) =
                    self.get_json_value_unlocked_bounded(namespace, &key, remaining)?
                {
                    json_bytes = json_bytes.checked_add(bytes).ok_or_else(|| {
                        store_budget_error("transaction touched JSON byte count overflow")
                    })?;
                    touched.json.insert((namespace.clone(), key), value);
                }
            }
        }
        super::super::transaction::expand_owner_transaction_dependencies(
            request,
            capacity,
            &mut touched,
            |namespace, key, remaining| {
                self.get_json_value_unlocked_bounded(namespace, key, remaining)
                    .map(|value| value.map(|(value, _)| value))
            },
        )?;
        let mut touched_blob_bytes = 0_usize;
        for (namespace, key) in &request.read_set().blobs {
            let remaining = capacity.blob_max_bytes.saturating_sub(touched_blob_bytes);
            if let Some((value, bytes)) =
                self.get_blob_unlocked_bounded(namespace, key, remaining)?
            {
                touched_blob_bytes = touched_blob_bytes.checked_add(bytes).ok_or_else(|| {
                    store_budget_error("transaction touched blob byte count overflow")
                })?;
                touched
                    .blobs
                    .insert((namespace.clone(), key.clone()), value);
            }
        }
        let (event_count, existing_event_ids, event_prefix_len) =
            self.transaction_event_usage(request, capacity)?;
        let usage = StoreBackendUsage {
            kv_entries: self
                .json_entry_count()?
                .saturating_add(self.blob_entry_count()?),
            blob_bytes: self.blob_total_bytes()?,
            event_count,
        };
        Ok((
            StoreTransactionContext {
                touched,
                usage,
                existing_event_ids,
            },
            event_prefix_len,
        ))
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(super) fn ensure_json_entry_budget(&self, namespace: &str, key: &str) -> Result<()> {
        if self.get_json_value_unlocked(namespace, key)?.is_some() {
            return Ok(());
        }
        let count = self.json_entry_count()?;
        if count >= self.capacity.kv_max_entries {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                count.saturating_add(1),
                self.capacity.kv_max_entries
            )));
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn ensure_blob_total_budget(
        &self,
        namespace: &str,
        key: &str,
        value_len: usize,
    ) -> Result<()> {
        let previous = self
            .get_blob_unlocked(namespace, key)?
            .map(|value| value.len())
            .unwrap_or(0);
        let next = self
            .blob_total_bytes()?
            .saturating_sub(previous)
            .saturating_add(value_len);
        if next > self.capacity.blob_max_bytes {
            return Err(store_budget_error(format!(
                "blob bytes {} exceed {}",
                next, self.capacity.blob_max_bytes
            )));
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn validate_snapshot_capacity(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        if events.len() > self.capacity.event_log_max_items {
            return Err(store_budget_error(format!(
                "event log items {} exceed {}",
                events.len(),
                self.capacity.event_log_max_items
            )));
        }
        for event in events {
            enforce_event_key_budget(self.capacity, event, "file_store_snapshot_import")?;
        }
        for doc in json_docs {
            enforce_logical_key_budget(
                self.capacity,
                &doc.namespace,
                &doc.key,
                "file_store_snapshot_import",
            )?;
        }
        for blob in blobs {
            enforce_logical_key_budget(
                self.capacity,
                &blob.namespace,
                &blob.key,
                "file_store_snapshot_import",
            )?;
        }
        let json_namespace_set = namespace_set(json_namespaces);
        let retained_json_entries =
            list_child_directory_names(&self.root.join("kv"), "file_store_json_quota")?
                .into_iter()
                .filter(|namespace| !json_namespace_set.contains(namespace.as_str()))
                .try_fold(0usize, |count, namespace| {
                    self.list_json_keys_unlocked(&namespace)
                        .map(|keys| count.saturating_add(keys.len()))
                })?;
        let final_json_entries = retained_json_entries.saturating_add(json_docs.len());
        if final_json_entries > self.capacity.kv_max_entries {
            return Err(store_budget_error(format!(
                "kv entries {} exceed {}",
                final_json_entries, self.capacity.kv_max_entries
            )));
        }
        let blob_namespace_set = namespace_set(blob_namespaces);
        let mut retained_blob_lengths = Vec::new();
        for namespace in
            list_child_directory_names(&self.root.join("blob"), "file_store_blob_quota")?
                .into_iter()
                .filter(|namespace| !blob_namespace_set.contains(namespace.as_str()))
        {
            for key in self.list_blob_keys_unlocked(&namespace)? {
                if let Some(value) = self.get_blob_unlocked(&namespace, &key)? {
                    retained_blob_lengths.push(value.len());
                }
            }
        }
        validate_restore_post_image_blob_bytes(
            self.capacity,
            retained_blob_lengths,
            blobs.iter().map(|blob| blob.value.len()),
        )?;
        Ok(())
    }

    pub(super) fn append_event_unchecked(&self, event: &MemoryStoreEvent) -> Result<()> {
        let path = self.events_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| Error::io("store_event_log", error))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| Error::io("store_event_log", error))?;
        let event_bytes = bm_core::compact_runtime::json::to_vec(event)
            .map_err(|error| Error::config("store_event_log", error.to_string()))?;
        #[cfg(feature = "nonproduction-replay-harness")]
        if std::env::var_os("BM_FILE_TRANSACTION_RECOVERY_WORKER").as_deref()
            == Some(std::ffi::OsStr::new("1"))
            && std::env::var_os("BM_FILE_TRANSACTION_CRASH_POINT").as_deref()
                == Some(std::ffi::OsStr::new("mid_event_append"))
        {
            file.write_all(&event_bytes[..event_bytes.len().max(2) / 2])
                .expect("write partial recovery-contract event");
            file.sync_all()
                .expect("sync partial recovery-contract event");
            std::process::exit(86);
        }
        file.write_all(&event_bytes)
            .map_err(|error| Error::io("store_event_log", error))?;
        file.write_all(b"\n")
            .map_err(|error| Error::io("store_event_log", error))?;
        if self.fsync {
            file.sync_all()
                .map_err(|error| Error::io("store_event_log", error))?;
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn with_exclusive_backend<T>(
        &self,
        stage: &'static str,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _lock = self.acquire_backend_lock(true, stage)?;
        self.recover_transaction_if_needed()?;
        operation()
    }

    pub(super) fn with_shared_backend<T>(
        &self,
        stage: &'static str,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        loop {
            let lock = self.acquire_backend_lock(false, stage)?;
            match fs::metadata(self.transaction_marker_path()) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return operation();
                }
                Err(error) => return Err(Error::io(stage, error)),
                Ok(_) => drop(lock),
            }

            let _lock = self.acquire_backend_lock(true, stage)?;
            self.recover_transaction_if_needed()?;
        }
    }

    pub(super) fn acquire_immutable_read_lock(&self) -> Result<FileBackendLock<'_>> {
        loop {
            let lock = self.acquire_backend_lock(false, "store_immutable_read_session")?;
            match fs::metadata(self.transaction_marker_path()) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(lock),
                Err(error) => return Err(Error::io("store_immutable_read_session", error)),
                Ok(_) => drop(lock),
            }
            let _lock = self.acquire_backend_lock(true, "store_immutable_read_session")?;
            self.recover_transaction_if_needed()?;
        }
    }

    pub(super) fn read_events_unlocked(&self) -> Result<Vec<MemoryStoreEvent>> {
        read_events_jsonl_bounded(
            &self.events_path(),
            self.capacity,
            self.capacity.snapshot_max_bytes,
            "store_event_log",
        )
    }

    pub(super) fn read_events_unlocked_bounded(
        &self,
        capacity: StoreCapacityBudget,
        already_used_json_bytes: usize,
    ) -> Result<Vec<MemoryStoreEvent>> {
        let path = self.events_path();
        let bytes = match fs::metadata(&path) {
            Ok(metadata) => usize::try_from(metadata.len()).map_err(|_| {
                store_budget_error("event log length does not fit the platform address space")
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(Error::io("store_consistent_read", error)),
        };
        if already_used_json_bytes.saturating_add(bytes) > capacity.snapshot_max_bytes {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                "event log exceeds the consistent known-key read budget",
            ));
        }
        read_events_jsonl_bounded(
            &path,
            capacity,
            capacity
                .snapshot_max_bytes
                .saturating_sub(already_used_json_bytes),
            "store_consistent_read_budget_exceeded",
        )
    }

    pub(super) fn read_scoped_events_unlocked_bounded(
        &self,
        scope: &crate::StoreScopedProjectionScope,
        capacity: StoreCapacityBudget,
        already_used_json_bytes: usize,
    ) -> Result<Vec<MemoryStoreEvent>> {
        let remaining = capacity
            .snapshot_max_bytes
            .checked_sub(already_used_json_bytes)
            .ok_or_else(|| {
                Error::config(
                    "store_scoped_projection_budget_exceeded",
                    "scoped JSON already exceeds the pinned projection byte budget",
                )
            })?;
        let events = read_events_jsonl_bounded(
            &self.events_path(),
            capacity,
            remaining,
            "store_scoped_projection_budget_exceeded",
        )?;
        Ok(events
            .into_iter()
            .filter(|event| {
                crate::store_internal::transaction::event_matches_scoped_projection(event, scope)
            })
            .collect())
    }

    pub(super) fn read_scoped_json_unlocked_exact(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<ScopedJsonRead> {
        let mut json = BTreeMap::new();
        let mut json_bytes = 0_usize;
        let mut observed = BTreeSet::new();
        let mut pending =
            scoped_projection_root_addresses(&request.json_namespaces, &request.scope)?
                .into_iter()
                .collect_btree_set();
        while let Some(address) = pending.pop_first() {
            if !observed.insert(address.clone()) {
                continue;
            }
            if observed.len() > capacity.kv_max_entries {
                return Err(Error::config(
                    "store_scoped_projection_budget_exceeded",
                    "scoped projection exact-key reads exceed the pinned operation entry budget",
                ));
            }
            let remaining = capacity.snapshot_max_bytes.saturating_sub(json_bytes);
            if let Some((value, bytes)) =
                self.get_json_value_unlocked_bounded(&address.0, &address.1, remaining)?
            {
                json_bytes = json_bytes.checked_add(bytes).ok_or_else(|| {
                    store_budget_error("scoped projection JSON byte count overflow")
                })?;
                json.insert(address, value);
                for dependency in scoped_projection_dependency_addresses(
                    &json,
                    &request.json_namespaces,
                    &request.scope,
                )? {
                    if !observed.contains(&dependency) {
                        pending.insert(dependency);
                    }
                }
            }
        }
        crate::store_internal::transaction::validate_scoped_recall_manifest_documents(
            &json,
            &BTreeMap::new(),
            &request.scope,
        )?;
        crate::store_internal::transaction::validate_scoped_control_plane_documents(
            &json,
            &request.scope,
            capacity.kv_max_entries,
        )?;
        Ok(ScopedJsonRead {
            documents: json,
            logical_bytes: json_bytes,
        })
    }

    pub(super) fn get_json_value_unlocked(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Value>> {
        let paths = self.json_paths(namespace, key)?;
        match fs::read(&paths.data_path) {
            Ok(bytes) => {
                self.require_key_index_matches(&paths.index_path, key, "file_store_json_read")?;
                bm_core::compact_runtime::json::from_slice(&bytes)
                    .map(Some)
                    .map_err(|error| Error::config("file_store_json_read", error.to_string()))
            }
            Err(error) if is_not_found_or_invalid_filename(&error) => {
                if self
                    .read_key_index(&paths.index_path, "file_store_json_read")?
                    .is_some()
                {
                    return Err(Error::config(
                        "file_store_json_read",
                        "file store key index has missing physical data",
                    ));
                }
                match fs::read(&paths.legacy_path) {
                    Ok(bytes) => bm_core::compact_runtime::json::from_slice(&bytes)
                        .map(Some)
                        .map_err(|error| Error::config("file_store_json_read", error.to_string())),
                    Err(error) if is_not_found_or_invalid_filename(&error) => Ok(None),
                    Err(error) => Err(Error::io("file_store_json_read", error)),
                }
            }
            Err(error) => Err(Error::io("file_store_json_read", error)),
        }
    }

    pub(super) fn get_json_value_unlocked_bounded(
        &self,
        namespace: &str,
        key: &str,
        max_logical_bytes: usize,
    ) -> Result<Option<(Value, usize)>> {
        let paths = self.json_paths(namespace, key)?;
        let bytes = match read_file_bounded(
            &paths.data_path,
            self.capacity.snapshot_max_bytes,
            "store_consistent_read_budget_exceeded",
        )? {
            Some(bytes) => {
                self.require_key_index_matches(&paths.index_path, key, "store_consistent_read")?;
                bytes
            }
            None => {
                if self
                    .read_key_index(&paths.index_path, "store_consistent_read")?
                    .is_some()
                {
                    return Err(Error::config(
                        "store_consistent_read",
                        "file store key index has missing physical data",
                    ));
                }
                let Some(bytes) = read_file_bounded(
                    &paths.legacy_path,
                    self.capacity.snapshot_max_bytes,
                    "store_consistent_read_budget_exceeded",
                )?
                else {
                    return Ok(None);
                };
                bytes
            }
        };
        let value = bm_core::compact_runtime::json::from_slice::<Value>(&bytes)
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?;
        let logical_bytes = bm_core::compact_runtime::json::to_vec(&value)
            .map_err(|error| Error::config("store_consistent_read", error.to_string()))?
            .len();
        if logical_bytes > max_logical_bytes {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                format!(
                    "logical JSON bytes {logical_bytes} exceed remaining budget {max_logical_bytes}"
                ),
            ));
        }
        Ok(Some((value, logical_bytes)))
    }

    pub(super) fn list_json_keys_unlocked(&self, namespace: &str) -> Result<Vec<String>> {
        self.validate_directory_component(namespace, "file_store_list")?;
        self.list_keys("kv", namespace, "json")
    }

    pub(super) fn get_blob_unlocked(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        let paths = self.blob_paths(namespace, key)?;
        match fs::read(&paths.data_path) {
            Ok(bytes) => {
                self.require_key_index_matches(&paths.index_path, key, "file_store_blob_read")?;
                Ok(Some(bytes))
            }
            Err(error) if is_not_found_or_invalid_filename(&error) => {
                if self
                    .read_key_index(&paths.index_path, "file_store_blob_read")?
                    .is_some()
                {
                    return Err(Error::config(
                        "file_store_blob_read",
                        "file store key index has missing physical data",
                    ));
                }
                match fs::read(&paths.legacy_path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(error) if is_not_found_or_invalid_filename(&error) => Ok(None),
                    Err(error) => Err(Error::io("file_store_blob_read", error)),
                }
            }
            Err(error) => Err(Error::io("file_store_blob_read", error)),
        }
    }

    pub(super) fn get_blob_unlocked_bounded(
        &self,
        namespace: &str,
        key: &str,
        max_bytes: usize,
    ) -> Result<Option<(Vec<u8>, usize)>> {
        let paths = self.blob_paths(namespace, key)?;
        let bytes = match read_file_bounded(
            &paths.data_path,
            max_bytes,
            "store_consistent_read_budget_exceeded",
        )? {
            Some(bytes) => {
                self.require_key_index_matches(&paths.index_path, key, "store_consistent_read")?;
                bytes
            }
            None => {
                if self
                    .read_key_index(&paths.index_path, "store_consistent_read")?
                    .is_some()
                {
                    return Err(Error::config(
                        "store_consistent_read",
                        "file store key index has missing physical data",
                    ));
                }
                let Some(bytes) = read_file_bounded(
                    &paths.legacy_path,
                    max_bytes,
                    "store_consistent_read_budget_exceeded",
                )?
                else {
                    return Ok(None);
                };
                bytes
            }
        };
        let byte_count = bytes.len();
        Ok(Some((bytes, byte_count)))
    }

    pub(super) fn list_blob_keys_unlocked(&self, namespace: &str) -> Result<Vec<String>> {
        self.validate_directory_component(namespace, "file_store_list")?;
        self.list_keys("blob", namespace, "bin")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn append_event_unlocked(&self, event: &MemoryStoreEvent) -> Result<()> {
        self.ensure_can_append_event(event)?;
        self.append_event_unchecked(event)
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(super) fn put_json_value_unlocked(
        &self,
        namespace: &str,
        key: &str,
        value: &Value,
    ) -> Result<()> {
        let paths = self.json_paths(namespace, key)?;
        self.ensure_json_entry_budget(namespace, key)?;
        self.ensure_key_index_available(&paths, key, "file_store_json_write")?;
        self.write_key_index(&paths.index_path, key, "file_store_json_write")?;
        self.maybe_crash_for_recovery_contract("after_json_index_before_data", false);
        let bytes = bm_core::compact_runtime::json::to_vec_pretty(value)
            .map_err(|error| Error::config("file_store_json_write", error.to_string()))?;
        atomic_write(
            &paths.data_path,
            &bytes,
            self.fsync,
            "file_store_json_write",
        )
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn delete_json_value_unlocked(&self, namespace: &str, key: &str) -> Result<bool> {
        let paths = self.json_paths(namespace, key)?;
        self.validate_v2_pair_for_delete(&paths, key, "file_store_json_delete")?;
        let mut deleted = false;
        deleted |= remove_file_if_exists(&paths.data_path, "file_store_json_delete")?;
        self.maybe_crash_for_recovery_contract("after_json_data_delete_before_index", false);
        deleted |= remove_file_if_exists(&paths.index_path, "file_store_json_delete")?;
        deleted |= remove_file_if_exists(&paths.legacy_path, "file_store_json_delete")?;
        Ok(deleted)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn put_blob_unlocked(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        let paths = self.blob_paths(namespace, key)?;
        self.ensure_blob_total_budget(namespace, key, value.len())?;
        self.ensure_key_index_available(&paths, key, "file_store_blob_write")?;
        self.write_key_index(&paths.index_path, key, "file_store_blob_write")?;
        atomic_write(&paths.data_path, value, self.fsync, "file_store_blob_write")
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn delete_blob_unlocked(&self, namespace: &str, key: &str) -> Result<bool> {
        let paths = self.blob_paths(namespace, key)?;
        self.validate_v2_pair_for_delete(&paths, key, "file_store_blob_delete")?;
        let mut deleted = false;
        deleted |= remove_file_if_exists(&paths.data_path, "file_store_blob_delete")?;
        deleted |= remove_file_if_exists(&paths.index_path, "file_store_blob_delete")?;
        deleted |= remove_file_if_exists(&paths.legacy_path, "file_store_blob_delete")?;
        Ok(deleted)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn replace_snapshot_unlocked(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<StoreSnapshotReplaceReport> {
        self.validate_snapshot_capacity(
            json_namespaces,
            blob_namespaces,
            json_docs,
            blobs,
            events,
        )?;
        let import_id = snapshot_import_id();
        let stage_root = self.root.join(format!(".snapshot-import-{import_id}"));
        let backup_root = self.root.join(format!(".snapshot-backup-{import_id}"));
        if stage_root.exists() || backup_root.exists() {
            return Err(Error::config(
                "file_store_snapshot_import",
                "snapshot staging directory already exists",
            ));
        }

        let prepare_result = self.prepare_snapshot_stage(&stage_root, json_docs, blobs, events);
        if let Err(error) = prepare_result {
            let _ = fs::remove_dir_all(&stage_root);
            return Err(error);
        }

        let json_deleted = count_deleted_json_keys(self, json_namespaces, json_docs)?;
        let blobs_deleted = count_deleted_blob_keys(self, blob_namespaces, blobs)?;

        let apply_result =
            self.apply_snapshot_stage(&stage_root, &backup_root, json_namespaces, blob_namespaces);
        if let Err(error) = apply_result {
            let _ = self.rollback_snapshot_stage(&backup_root, json_namespaces, blob_namespaces);
            let _ = fs::remove_dir_all(&stage_root);
            let _ = fs::remove_dir_all(&backup_root);
            return Err(error);
        }
        let _ = fs::remove_dir_all(&stage_root);
        let _ = fs::remove_dir_all(&backup_root);

        Ok(StoreSnapshotReplaceReport {
            json_deleted,
            blobs_deleted,
            events_imported: events.len(),
        })
    }
}

impl StoreEventLog for FileStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    fn append_event(&self, event: MemoryStoreEvent) -> Result<()> {
        self.with_exclusive_backend("store_event_log", || self.append_event_unlocked(&event))
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        self.with_shared_backend("store_event_log", || self.read_events_unlocked())
    }
}

pub(crate) fn read_metric_events_from_root(
    root: &Path,
    capacity: StoreCapacityBudget,
) -> Result<StoreMetricEventSourceRead> {
    let manifest_path = root.join("manifest.json");
    let event_path = root.join("events").join("events.jsonl");
    let manifest_metadata_bytes =
        required_metric_source_file_len(&manifest_path, "runtime_metrics_event_bytes")?;
    let event_metadata_bytes =
        optional_metric_source_file_len(&event_path, "runtime_metrics_event_bytes")?;
    let metadata_total = manifest_metadata_bytes
        .checked_add(event_metadata_bytes)
        .ok_or_else(|| {
            Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric source metadata byte count overflow",
            )
        })?;
    if metadata_total > capacity.snapshot_max_bytes {
        return Err(Error::config(
            "runtime_metrics_event_bytes",
            "runtime metric source exceeds the active aggregate byte budget",
        ));
    }
    let manifest_bytes = read_file_bounded(
        &manifest_path,
        capacity.snapshot_max_bytes,
        "runtime_metrics_event_bytes",
    )?
    .ok_or_else(|| Error::config("runtime_metrics_event_store", "store manifest is required"))?;
    if manifest_bytes.len() != manifest_metadata_bytes {
        return Err(Error::config(
            "runtime_metrics_event_store",
            "runtime metric manifest changed during its bounded read",
        ));
    }
    let manifest: StoreSchemaManifest = bm_core::compact_runtime::json::from_slice(&manifest_bytes)
        .map_err(|error| Error::config("runtime_metrics_event_store", error.to_string()))?;
    if manifest.schema_id != STORE_SCHEMA_ID || manifest.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config(
            "runtime_metrics_event_store",
            format!(
                "unsupported store schema {} version {}",
                manifest.schema_id, manifest.schema_version
            ),
        ));
    }
    let remaining_bytes = capacity
        .snapshot_max_bytes
        .checked_sub(manifest_bytes.len())
        .ok_or_else(|| {
            Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric manifest exceeds the active byte budget",
            )
        })?;
    let (events, event_bytes) = read_events_jsonl_bounded_with_receipt(
        &event_path,
        capacity,
        remaining_bytes,
        "runtime_metrics_event_capacity",
        "runtime_metrics_event_bytes",
    )?;
    if event_bytes != event_metadata_bytes {
        return Err(Error::config(
            "runtime_metrics_event_store",
            "runtime metric event file changed during its bounded read",
        ));
    }
    Ok(StoreMetricEventSourceRead {
        events,
        accounted_snapshot_bytes: manifest_bytes.len().checked_add(event_bytes).ok_or_else(
            || {
                Error::config(
                    "runtime_metrics_event_bytes",
                    "runtime metric source byte count overflow",
                )
            },
        )?,
    })
}

pub(super) fn required_metric_source_file_len(path: &Path, stage: &'static str) -> Result<usize> {
    let metadata = std::fs::metadata(path).map_err(|error| Error::io(stage, error))?;
    usize::try_from(metadata.len()).map_err(|_| {
        Error::config(
            stage,
            "runtime metric source file exceeds the platform address space",
        )
    })
}

pub(super) fn optional_metric_source_file_len(path: &Path, stage: &'static str) -> Result<usize> {
    match std::fs::metadata(path) {
        Ok(metadata) => usize::try_from(metadata.len()).map_err(|_| {
            Error::config(
                stage,
                "runtime metric source file exceeds the platform address space",
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(Error::io(stage, error)),
    }
}

pub(super) fn read_file_bounded(
    path: &Path,
    max_bytes: usize,
    stage: &'static str,
) -> Result<Option<Vec<u8>>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if is_not_found_or_invalid_filename(&error) => return Ok(None),
        Err(error) => return Err(Error::io(stage, error)),
    };
    let metadata_len = file
        .metadata()
        .map_err(|error| Error::io(stage, error))?
        .len();
    if metadata_len > max_bytes as u64 {
        return Err(Error::config(
            stage,
            format!("file bytes {metadata_len} exceed remaining budget {max_bytes}"),
        ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata_len).unwrap_or(max_bytes));
    Read::by_ref(&mut file)
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::io(stage, error))?;
    if bytes.len() > max_bytes {
        return Err(Error::config(
            stage,
            format!(
                "streamed file bytes {} exceed remaining budget {max_bytes}",
                bytes.len()
            ),
        ));
    }
    Ok(Some(bytes))
}

pub(super) fn read_events_jsonl_bounded(
    path: &Path,
    capacity: StoreCapacityBudget,
    max_bytes: usize,
    stage: &'static str,
) -> Result<Vec<MemoryStoreEvent>> {
    read_events_jsonl_bounded_with_receipt(path, capacity, max_bytes, stage, stage)
        .map(|(events, _)| events)
}

pub(super) fn read_events_jsonl_bounded_with_receipt(
    path: &Path,
    capacity: StoreCapacityBudget,
    max_bytes: usize,
    item_stage: &'static str,
    byte_stage: &'static str,
) -> Result<(Vec<MemoryStoreEvent>, usize)> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), 0));
        }
        Err(error) => return Err(Error::io(byte_stage, error)),
    };
    let metadata_len = file
        .metadata()
        .map_err(|error| Error::io(byte_stage, error))?
        .len();
    if metadata_len > max_bytes as u64 {
        return Err(Error::config(
            byte_stage,
            "runtime metric event bytes exceed the active aggregate budget",
        ));
    }
    read_events_from_reader_bounded(
        BufReader::new(file),
        capacity,
        max_bytes,
        item_stage,
        byte_stage,
    )
}

pub(super) fn read_events_jsonl_prefix_bounded(
    path: &Path,
    prefix_len: u64,
    capacity: StoreCapacityBudget,
    max_bytes: usize,
    stage: &'static str,
) -> Result<Vec<MemoryStoreEvent>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && prefix_len == 0 => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(Error::io(stage, error)),
    };
    let metadata_len = file
        .metadata()
        .map_err(|error| Error::io(stage, error))?
        .len();
    if prefix_len > metadata_len || prefix_len > max_bytes as u64 {
        return Err(Error::config(
            stage,
            format!(
                "event journal prefix {prefix_len} exceeds physical length {metadata_len} or budget {max_bytes}"
            ),
        ));
    }
    if prefix_len > 0 {
        file.seek(SeekFrom::Start(prefix_len - 1))
            .map_err(|error| Error::io(stage, error))?;
        let mut boundary = [0_u8; 1];
        file.read_exact(&mut boundary)
            .map_err(|error| Error::io(stage, error))?;
        if boundary != [b'\n'] {
            return Err(Error::config(
                stage,
                "event journal prefix must end on an exact JSONL record boundary",
            ));
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|error| Error::io(stage, error))?;
    }
    read_events_from_reader_bounded(
        BufReader::new(file.take(prefix_len)),
        capacity,
        usize::try_from(prefix_len)
            .map_err(|_| store_budget_error("event prefix exceeds platform address space"))?,
        stage,
        stage,
    )
    .map(|(events, _)| events)
}

pub(super) fn read_events_from_reader_bounded(
    mut reader: impl BufRead,
    capacity: StoreCapacityBudget,
    max_bytes: usize,
    item_stage: &'static str,
    byte_stage: &'static str,
) -> Result<(Vec<MemoryStoreEvent>, usize)> {
    let mut events = Vec::new();
    let mut line = Vec::new();
    let mut consumed = 0_usize;
    loop {
        let buffer = reader
            .fill_buf()
            .map_err(|error| Error::io(byte_stage, error))?;
        if buffer.is_empty() {
            if !line.is_empty() {
                push_bounded_event_line(&mut events, &line, capacity, item_stage, byte_stage)?;
            }
            break;
        }
        let (take, terminated) = match buffer.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index.saturating_add(1), true),
            None => (buffer.len(), false),
        };
        consumed = consumed
            .checked_add(take)
            .ok_or_else(|| store_budget_error("event log aggregate byte count overflow"))?;
        let content_len = take.saturating_sub(usize::from(terminated));
        if consumed > max_bytes || line.len().saturating_add(content_len) > max_bytes {
            return Err(Error::config(
                byte_stage,
                "event log line or aggregate bytes exceed operation budget",
            ));
        }
        line.extend_from_slice(&buffer[..content_len]);
        reader.consume(take);
        if terminated {
            push_bounded_event_line(&mut events, &line, capacity, item_stage, byte_stage)?;
            line.clear();
        }
    }
    Ok((events, consumed))
}

pub(super) fn push_bounded_event_line(
    events: &mut Vec<MemoryStoreEvent>,
    raw: &[u8],
    capacity: StoreCapacityBudget,
    item_stage: &'static str,
    schema_stage: &'static str,
) -> Result<()> {
    if raw.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(());
    }
    if events.len().saturating_add(1) > capacity.event_log_max_items {
        return Err(Error::config(
            item_stage,
            "event items exceed the active aggregate budget",
        ));
    }
    let event: MemoryStoreEvent = bm_core::compact_runtime::json::from_slice(raw)
        .map_err(|error| Error::config(schema_stage, error.to_string()))?;
    event.validate_current_schema(schema_stage)?;
    events.push(event);
    Ok(())
}

pub(super) fn events_jsonl_bytes(events: &[MemoryStoreEvent]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for event in events {
        serde_json::to_writer(&mut bytes, event)
            .map_err(|error| Error::config("file_store_transaction", error.to_string()))?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn transaction_contains_operation_pair(request: &StoreTransactionRequest) -> bool {
    let namespaces = request
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreEngineMutation::PutJson { namespace, .. } => Some(namespace.as_str()),
            _ => None,
        })
        .collect_btree_set();
    namespaces.contains(MEMORY_MUTATION_RECEIPT_NAMESPACE)
        && namespaces.contains(MEMORY_MUTATION_AUDIT_NAMESPACE)
}

#[cfg(not(feature = "nonproduction-replay-harness"))]
pub(super) const fn transaction_contains_operation_pair(
    _request: &StoreTransactionRequest,
) -> bool {
    false
}

impl StoreEngine for FileStoreEngine {
    fn admission_authority(&self) -> &StoreAdmissionAuthority {
        &self.admission_authority
    }

    fn read_metric_events(
        &self,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        self.with_shared_backend("runtime_metrics_event_store", || {
            read_metric_events_from_root(&self.root, capacity)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn store_capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn commit_transaction_admitted(
        &self,
        request: &StoreTransactionRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<StoreTransactionReport> {
        let _lock = self.acquire_backend_lock(true, "memory_write_transaction")?;
        self.recover_transaction_if_needed()?;
        admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
        let (context, event_prefix_len) =
            self.load_transaction_context(request, admission.operation_capacity())?;
        let plan = apply_transaction(admission, request, &context)?;
        let appended_events = plan
            .effective_request
            .mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreEngineMutation::AppendEvent { event } => Some((**event).clone()),
                _ => None,
            })
            .collect();
        let before = Self::transaction_image(
            &context.touched,
            request.read_set(),
            FileTransactionEventsImage::Append {
                prefix_len: event_prefix_len,
                events: Vec::new(),
            },
        );
        let after = Self::transaction_image(
            &plan.next_touched,
            request.read_set(),
            FileTransactionEventsImage::Append {
                prefix_len: event_prefix_len,
                events: appended_events,
            },
        );
        let mut journal = FileTransactionJournal::new(
            plan.effective_request.transaction_id.clone(),
            before,
            after,
        )?;
        self.write_transaction_journal(&journal)?;
        let contains_operation_pair = transaction_contains_operation_pair(&plan.effective_request);
        self.maybe_crash_for_recovery_contract(
            "after_prepare_before_apply",
            contains_operation_pair,
        );
        self.maybe_pause_for_recovery_contract("after_prepare_before_apply");

        self.restore_transaction_image(&journal.after)?;
        self.maybe_crash_for_recovery_contract(
            "after_apply_before_commit",
            contains_operation_pair,
        );
        self.maybe_pause_for_recovery_contract("after_apply_before_commit");

        journal.state = FileTransactionJournalState::Committed;
        journal.refresh_checksum()?;
        self.write_transaction_journal(&journal)?;
        self.maybe_crash_for_recovery_contract(
            "after_commit_before_cleanup",
            contains_operation_pair,
        );

        self.remove_transaction_journal("file_store_transaction")?;
        Ok(plan.report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn read_consistent(
        &self,
        request: &StoreConsistentReadRequest,
    ) -> Result<StoreConsistentReadResult> {
        self.with_shared_backend("store_consistent_read", || {
            let mut state = BackendTransactionState::default();
            for address in &request.json {
                if let Some(value) =
                    self.get_json_value_unlocked(&address.namespace, &address.key)?
                {
                    state
                        .json
                        .insert((address.namespace.clone(), address.key.clone()), value);
                }
            }
            for address in &request.blobs {
                if let Some(value) = self.get_blob_unlocked(&address.namespace, &address.key)? {
                    state
                        .blobs
                        .insert((address.namespace.clone(), address.key.clone()), value);
                }
            }
            if request.include_events {
                state.events = self.read_events_unlocked()?;
            }
            Ok(read_consistent_from_state(request, &state))
        })
    }

    fn read_consistent_known_keys(
        &self,
        json_keys: &[(String, String)],
        blob_keys: &[(String, String)],
        include_events: bool,
        capacity: StoreCapacityBudget,
    ) -> Result<StoreBoundedKnownKeyReadResult> {
        let requested_entries = json_keys.len().saturating_add(blob_keys.len());
        if requested_entries > capacity.kv_max_entries {
            return Err(Error::config(
                "store_consistent_read_budget_exceeded",
                format!(
                    "requested entries {requested_entries} exceed {}",
                    capacity.kv_max_entries
                ),
            ));
        }
        let mut addresses = BTreeSet::new();
        for (kind, keys) in [("json", json_keys), ("blob", blob_keys)] {
            for (namespace, key) in keys {
                enforce_logical_key_budget(capacity, namespace, key, "store_consistent_read")?;
                if !addresses.insert((kind, namespace.as_str(), key.as_str())) {
                    return Err(Error::config(
                        "store_consistent_read",
                        format!("duplicate {kind} known-key address {namespace}/{key}"),
                    ));
                }
            }
        }
        self.with_shared_backend("store_consistent_read", || {
            let mut json = BTreeMap::new();
            let mut json_bytes = 0_usize;
            for (namespace, key) in json_keys {
                let remaining = capacity.snapshot_max_bytes.saturating_sub(json_bytes);
                if let Some((value, bytes)) =
                    self.get_json_value_unlocked_bounded(namespace, key, remaining)?
                {
                    json_bytes = json_bytes.checked_add(bytes).ok_or_else(|| {
                        store_budget_error("consistent known-key JSON byte count overflow")
                    })?;
                    json.insert((namespace.clone(), key.clone()), value);
                }
            }
            let mut blobs = BTreeMap::new();
            let mut blob_bytes = 0_usize;
            for (namespace, key) in blob_keys {
                let remaining = capacity.blob_max_bytes.saturating_sub(blob_bytes);
                if let Some((value, bytes)) =
                    self.get_blob_unlocked_bounded(namespace, key, remaining)?
                {
                    blob_bytes = blob_bytes.checked_add(bytes).ok_or_else(|| {
                        store_budget_error("consistent known-key blob byte count overflow")
                    })?;
                    blobs.insert((namespace.clone(), key.clone()), value);
                }
            }
            let events = if include_events {
                self.read_events_unlocked_bounded(capacity, json_bytes)?
            } else {
                Vec::new()
            };
            read_bounded_known_keys_from_parts(
                json_keys,
                blob_keys,
                include_events,
                capacity,
                &json,
                &blobs,
                &events,
            )
        })
    }

    fn open_immutable_read_session<'a>(
        &'a self,
        capacity: StoreCapacityBudget,
    ) -> Result<Box<dyn StoreImmutableReadSession + 'a>> {
        validate_immutable_read_session_capacity(self.capacity, capacity)?;
        Ok(Box::new(FileImmutableReadSession {
            engine: self,
            _lock: self.acquire_immutable_read_lock()?,
            read: StoreReadSessionState::new(capacity),
        }))
    }

    fn read_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<crate::StoreScopedProjection> {
        self.with_shared_backend("store_scoped_projection", || {
            let scoped_json = self.read_scoped_json_unlocked_exact(request, capacity)?;
            let events = if request.include_events {
                self.read_scoped_events_unlocked_bounded(
                    &request.scope,
                    capacity,
                    scoped_json.logical_bytes,
                )?
            } else {
                Vec::new()
            };
            read_scoped_projection_from_parts(request, capacity, &scoped_json.documents, &events)
        })
    }

    fn read_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionRequest,
        capacity: StoreCapacityBudget,
    ) -> Result<super::super::engine::StoreScopedVisualMediaProjection> {
        self.with_shared_backend("store_scoped_visual_media", || {
            let scoped_json = self.read_scoped_json_unlocked_exact(request, capacity)?;
            let events = if request.include_events {
                self.read_scoped_events_unlocked_bounded(
                    &request.scope,
                    capacity,
                    scoped_json.logical_bytes,
                )?
            } else {
                Vec::new()
            };
            let projection = read_scoped_projection_from_parts(
                request,
                capacity,
                &scoped_json.documents,
                &events,
            )?;
            super::super::engine::collect_scoped_visual_media_under_fence(
                projection,
                capacity,
                |key, remaining| {
                    self.get_blob_unlocked_bounded(
                        super::super::perception::PERCEPTION_MEDIA_NAMESPACE,
                        key,
                        remaining,
                    )
                    .map(|value| value.map(|(bytes, _)| bytes))
                },
            )
        })
    }

    fn replace_scoped_projection(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, None, admission)
    }

    fn replace_scoped_projection_with_visual_media(
        &self,
        request: &crate::StoreScopedProjectionReplaceRequest,
        media_blobs: &[StoreSnapshotBlob],
        admission: &StoreTransactionAdmission,
    ) -> Result<crate::StoreScopedProjectionReplaceReport> {
        self.replace_scoped_projection_internal(request, Some(media_blobs), admission)
    }

    fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.with_shared_backend("file_store_json_read", || {
            self.get_json_value_unlocked(namespace, key)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_json_value(&self, namespace: &str, key: &str, value: Value) -> Result<()> {
        self.with_exclusive_backend("file_store_json_write", || {
            self.put_json_value_unlocked(namespace, key, &value)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_json_value(&self, namespace: &str, key: &str) -> Result<bool> {
        self.with_exclusive_backend("file_store_json_delete", || {
            self.delete_json_value_unlocked(namespace, key)
        })
    }

    fn list_json_keys(&self, namespace: &str) -> Result<Vec<String>> {
        self.with_shared_backend("file_store_list", || {
            self.list_json_keys_unlocked(namespace)
        })
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.with_shared_backend("file_store_blob_read", || {
            self.get_blob_unlocked(namespace, key)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn put_blob(&self, namespace: &str, key: &str, value: &[u8]) -> Result<()> {
        self.with_exclusive_backend("file_store_blob_write", || {
            self.put_blob_unlocked(namespace, key, value)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn delete_blob(&self, namespace: &str, key: &str) -> Result<bool> {
        self.with_exclusive_backend("file_store_blob_delete", || {
            self.delete_blob_unlocked(namespace, key)
        })
    }

    fn list_blob_keys(&self, namespace: &str) -> Result<Vec<String>> {
        self.with_shared_backend("file_store_list", || {
            self.list_blob_keys_unlocked(namespace)
        })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    fn replace_snapshot(
        &self,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<StoreSnapshotReplaceReport> {
        self.with_exclusive_backend("file_store_snapshot_import", || {
            self.replace_snapshot_unlocked(
                json_namespaces,
                blob_namespaces,
                json_docs,
                blobs,
                events,
            )
        })
    }
}

impl FileStoreEngine {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn prepare_snapshot_stage(
        &self,
        stage_root: &Path,
        json_docs: &[StoreSnapshotJsonDoc],
        blobs: &[StoreSnapshotBlob],
        events: &[MemoryStoreEvent],
    ) -> Result<()> {
        fs::create_dir_all(stage_root.join("events"))
            .map_err(|error| Error::io("file_store_snapshot_import", error))?;
        let mut event_ids = BTreeSet::new();
        let mut event_bytes = Vec::new();
        for event in events {
            if !event_ids.insert(event.event_id.clone()) {
                return Err(Error::config(
                    "store_event_log",
                    format!("duplicate event id {}", event.event_id),
                ));
            }
            serde_json::to_writer(&mut event_bytes, event)
                .map_err(|error| Error::config("store_event_log", error.to_string()))?;
            event_bytes.push(b'\n');
        }
        atomic_write(
            &stage_root.join("events").join("events.jsonl"),
            &event_bytes,
            self.fsync,
            "file_store_snapshot_import",
        )?;
        for doc in json_docs {
            self.write_json_value_at_root(
                stage_root,
                &doc.namespace,
                &doc.key,
                &doc.value,
                "file_store_snapshot_import",
            )?;
        }
        for blob in blobs {
            self.write_blob_at_root(
                stage_root,
                &blob.namespace,
                &blob.key,
                &blob.value,
                "file_store_snapshot_import",
            )?;
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn apply_snapshot_stage(
        &self,
        stage_root: &Path,
        backup_root: &Path,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
    ) -> Result<()> {
        fs::create_dir_all(backup_root)
            .map_err(|error| Error::io("file_store_snapshot_import", error))?;
        fs::create_dir_all(self.root.join("events"))
            .map_err(|error| Error::io("file_store_snapshot_import", error))?;
        move_path_if_exists(
            &self.events_path(),
            &backup_root.join("events").join("events.jsonl"),
            self.fsync,
            "file_store_snapshot_import",
        )?;
        for namespace in json_namespaces {
            move_path_if_exists(
                &self.json_dir(namespace),
                &backup_root.join("kv").join(namespace),
                self.fsync,
                "file_store_snapshot_import",
            )?;
        }
        for namespace in blob_namespaces {
            move_path_if_exists(
                &self.blob_dir(namespace),
                &backup_root.join("blob").join(namespace),
                self.fsync,
                "file_store_snapshot_import",
            )?;
        }

        move_path_if_exists(
            &stage_root.join("events").join("events.jsonl"),
            &self.events_path(),
            self.fsync,
            "file_store_snapshot_import",
        )?;
        for namespace in json_namespaces {
            move_path_if_exists(
                &stage_root.join("kv").join(namespace),
                &self.json_dir(namespace),
                self.fsync,
                "file_store_snapshot_import",
            )?;
        }
        for namespace in blob_namespaces {
            move_path_if_exists(
                &stage_root.join("blob").join(namespace),
                &self.blob_dir(namespace),
                self.fsync,
                "file_store_snapshot_import",
            )?;
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn rollback_snapshot_stage(
        &self,
        backup_root: &Path,
        json_namespaces: &[&str],
        blob_namespaces: &[&str],
    ) -> Result<()> {
        remove_path_if_exists(&self.events_path(), "file_store_snapshot_rollback")?;
        move_path_if_exists(
            &backup_root.join("events").join("events.jsonl"),
            &self.events_path(),
            self.fsync,
            "file_store_snapshot_rollback",
        )?;
        for namespace in json_namespaces {
            remove_path_if_exists(&self.json_dir(namespace), "file_store_snapshot_rollback")?;
            move_path_if_exists(
                &backup_root.join("kv").join(namespace),
                &self.json_dir(namespace),
                self.fsync,
                "file_store_snapshot_rollback",
            )?;
        }
        for namespace in blob_namespaces {
            remove_path_if_exists(&self.blob_dir(namespace), "file_store_snapshot_rollback")?;
            move_path_if_exists(
                &backup_root.join("blob").join(namespace),
                &self.blob_dir(namespace),
                self.fsync,
                "file_store_snapshot_rollback",
            )?;
        }
        Ok(())
    }
}

pub(super) fn canonical_root_gate(root: &Path) -> Result<Arc<Mutex<()>>> {
    let gates = CANONICAL_ROOT_GATES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut gates = gates.lock().map_err(|_| {
        Error::config(
            "store_transaction_lock_failed",
            "canonical file-store root registry is poisoned",
        )
    })?;
    gates.retain(|_, gate| gate.strong_count() > 0);
    if let Some(gate) = gates.get(root).and_then(Weak::upgrade) {
        return Ok(gate);
    }
    let gate = Arc::new(Mutex::new(()));
    gates.insert(root.to_path_buf(), Arc::downgrade(&gate));
    Ok(gate)
}

pub(super) fn has_complete_journal_shape(bytes: &[u8]) -> bool {
    let Ok(Value::Object(journal)) = bm_core::compact_runtime::json::from_slice::<Value>(bytes)
    else {
        return false;
    };
    [
        "schema_version",
        "transaction_id",
        "state",
        "before",
        "after",
        "checksum",
    ]
    .into_iter()
    .all(|field| journal.contains_key(field))
}

pub(super) fn collect_tmp_files(root: &Path, findings: &mut Vec<String>) -> Result<()> {
    let Ok(entries) = fs::read_dir(root) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("file_store_repair", error))?;
        let path = entry.path();
        if path.is_dir() {
            collect_tmp_files(&path, findings)?;
        } else if path.extension().and_then(|value| value.to_str()) == Some("tmp") {
            findings.push(path.to_string_lossy().to_string());
        }
    }
    findings.compact_sort();
    Ok(())
}

pub(super) fn contains_persistent_file(root: &Path) -> Result<bool> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::io("file_store_manifest", error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("file_store_manifest", error))?;
        let file_type = entry
            .file_type()
            .map_err(|error| Error::io("file_store_manifest", error))?;
        let path = entry.path();
        if file_type.is_dir() {
            if contains_persistent_file(&path)? {
                return Ok(true);
            }
        } else if path.extension().and_then(|value| value.to_str()) != Some("tmp") {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn read_directory_entries_strict_bounded(
    root: &Path,
    max_entries: usize,
    stage: &'static str,
) -> Result<Vec<fs::DirEntry>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(stage, error)),
    };
    let mut bounded = Vec::with_capacity(max_entries.min(256));
    for entry in entries {
        if bounded.len() >= max_entries {
            return Err(store_budget_error(format!(
                "{stage} directory entries exceed {max_entries}"
            )));
        }
        bounded.push(entry.map_err(|error| Error::io(stage, error))?);
    }
    let mut entries = bounded;
    entries.compact_sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

pub(super) fn entry_name_utf8(entry: &fs::DirEntry, stage: &'static str) -> Result<String> {
    entry
        .file_name()
        .into_string()
        .map_err(|_| Error::config(stage, "file store path is not valid UTF-8"))
}

pub(super) fn is_orphan_tmp_path(path: &Path) -> bool {
    path.extension().and_then(|value| value.to_str()) == Some("tmp")
}

pub(super) fn list_child_directory_names(root: &Path, stage: &'static str) -> Result<Vec<String>> {
    list_child_directory_names_bounded(root, usize::MAX, stage)
}
