use super::*;

impl EmbeddedFlashStore {
    pub(crate) fn validate_mounted_generation(&self) -> Result<()> {
        let current = self
            .root_gate
            .lock()
            .map_err(|_| Error::config_code("embedded_store_generation", "root_gate_poisoned"))?;
        self.require_current(*current)
    }

    pub(super) fn require_current(&self, current: u64) -> Result<()> {
        if self.generation.load(Ordering::Relaxed) != current {
            return Err(Error::conflict(
                "embedded_store_generation",
                "store changed since this handle was opened",
            ));
        }
        Ok(())
    }

    fn apply_blob_redo(&self, rec: &EmbeddedRedoRecord) -> Result<()> {
        let (namespace, key, value) = match rec {
            EmbeddedRedoRecord::PutBlob {
                namespace,
                key,
                bytes,
            } => (namespace, key, Some(bytes.as_slice())),
            EmbeddedRedoRecord::DeleteBlob { namespace, key } => (namespace, key, None),
            _ => return Ok(()),
        };
        self.materialize_blob(&self.blob_rel(namespace, key)?, namespace, key, value)
    }

    pub(super) fn flush_pending_blobs_locked(&self) -> Result<()> {
        let mut pending = self
            .pending_blob_redo
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for rec in pending.iter() {
            self.apply_blob_redo(rec)?;
        }
        pending.clear();
        Ok(())
    }

    pub(crate) fn commit_redo_wal(&self, wal: &EmbeddedRedoWal) -> Result<()> {
        self.commit_with_checkpoint(wal, None)
    }

    pub(crate) fn commit_with_checkpoint(
        &self,
        wal: &EmbeddedRedoWal,
        preimage: Option<Checkpoint<'_>>,
    ) -> Result<()> {
        let frame = encode_wal_frame(wal)?;
        let mut generation = self.root_gate.lock().map_err(|_| {
            Error::config_code("memory_write_transaction", "embedded_root_gate_poisoned")
        })?;
        self.require_current(*generation)?;
        self.flush_pending_blobs_locked()?;
        let wal_rel = self.check_rel(WAL_LOG_FILE)?;
        let limit = self.wal_read_limit();
        if frame.len() > limit {
            return Err(store_budget_error(
                "embedded transaction exceeds WAL recovery budget",
            ));
        }
        if self
            .wal_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .saturating_add(frame.len())
            > limit
        {
            let state = preimage
                .ok_or_else(|| store_budget_error("embedded WAL exceeds recovery budget"))?;
            self.write_snapshot_locked(state.0, state.1)?;
        }
        for record in &wal.records {
            if let EmbeddedRedoRecord::PutBlob { namespace, key, .. }
            | EmbeddedRedoRecord::DeleteBlob { namespace, key } = record
            {
                self.read_blob_entry_locked(
                    namespace,
                    key,
                    self.recovery_ceiling,
                    "embedded_store_blob_preflight",
                )?;
            }
        }
        let mut stats = self.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(append_error) = self.io.append_file_durable(wal_rel, &frame, self.fsync) {
            // Adapters may report a sync error even after writing the entire frame.
            // Remove just that attempt before reporting a determinate rollback.
            if let Err(recovery_error) = self.restore_wal_prefix(wal_rel, stats.1) {
                // Invalidate existing handles until recovery observes a usable frame boundary.
                *generation += 1;
                return Err(recovery_error);
            }
            return Err(append_error);
        }
        *generation += 1;
        self.generation.store(*generation, Ordering::Relaxed);
        stats.0 += 1;
        stats.1 += frame.len();
        // WAL is authoritative after append. Never expose blob changes before it.
        for (i, rec) in wal.records.iter().enumerate() {
            if self.apply_blob_redo(rec).is_err() {
                let mut pending = self
                    .pending_blob_redo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                pending.extend(
                    wal.records[i..]
                        .iter()
                        .filter(|r| {
                            matches!(
                                r,
                                EmbeddedRedoRecord::PutBlob { .. }
                                    | EmbeddedRedoRecord::DeleteBlob { .. }
                            )
                        })
                        .cloned(),
                );
                break;
            }
        }
        Ok(())
    }

    fn restore_wal_prefix(&self, wal: &str, committed_len: usize) -> Result<()> {
        let observed = self
            .io
            .read_file_optional(wal, self.wal_read_limit())?
            .unwrap_or_default();
        let prefix = observed.get(..committed_len).ok_or_else(|| {
            Error::config_code("embedded_wal_recovery", "missing_committed_prefix")
        })?;
        if observed.len() > committed_len {
            let staging = self.check_rel(SNAPSHOT_STAGING_FILE)?;
            self.io
                .write_file_atomic(staging, wal, prefix, self.fsync)?;
        }
        Ok(())
    }

    pub(super) fn wal_read_limit(&self) -> usize {
        self.recovery_ceiling
            .import_max_bytes
            .saturating_add(self.recovery_ceiling.blob_max_bytes.saturating_mul(2))
            .max(128 * 1024)
    }

    pub(crate) fn reserve_batch_frame(&self, preimage: Checkpoint<'_>, limit: usize) -> Result<()> {
        let current = self.wal_stats.lock().unwrap_or_else(|e| e.into_inner()).1;
        if current.saturating_add(limit.saturating_mul(2)) > self.wal_read_limit() {
            self.checkpoint_if_needed(preimage.0, preimage.1, true)?;
        }
        Ok(())
    }

    pub(crate) fn checkpoint_if_needed(
        &self,
        json: &BTreeMap<(String, String), Box<[u8]>>,
        events: &[MemoryStoreEvent],
        force: bool,
    ) -> Result<bool> {
        let mut guard = self
            .root_gate
            .lock()
            .map_err(|_| Error::config("embedded_store_sync", "embedded root gate poisoned"))?;
        self.require_current(*guard)?;
        self.flush_pending_blobs_locked()?;
        let (frames, bytes) = *self.wal_stats.lock().unwrap_or_else(|e| e.into_inner());
        let should = if force {
            frames > 0 || bytes > 0
        } else {
            frames >= WAL_IDLE_CHECKPOINT_FRAMES || bytes >= WAL_IDLE_CHECKPOINT_BYTES
        };
        if !should {
            return Ok(false);
        }
        *guard += 1;
        self.generation.store(*guard, Ordering::Relaxed);
        self.write_snapshot_locked(json, events)?;
        Ok(true)
    }
}
