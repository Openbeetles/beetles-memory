use super::*;

impl EmbeddedFlashStore {
    pub(crate) fn validate_mounted_generation(&self) -> Result<()> {
        let current = lock_mutex(
            &self.root_gate,
            "embedded_store_generation",
            "root_gate_poisoned",
        )?;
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

    fn apply_blob_redo_into_live(
        &self,
        rec: &EmbeddedRedoRecord,
        old_rels: &mut Vec<String>,
    ) -> Result<()> {
        match rec {
            EmbeddedRedoRecord::PutBlob {
                namespace,
                key,
                bytes,
            } => {
                let rel = self.write_blob_entry_locked(
                    namespace,
                    key,
                    bytes,
                    false,
                    "embedded_store_blob_commit",
                )?;
                let mut live = lock_mutex(
                    &self.live_blobs,
                    "embedded_store_blob_commit",
                    "embedded_live_blobs_poisoned",
                )?;
                if let Some((prev_rel, _)) =
                    live.insert((namespace.clone(), key.clone()), (rel.clone(), bytes.len()))
                {
                    if prev_rel != rel {
                        old_rels.push(prev_rel);
                    }
                }
            }
            EmbeddedRedoRecord::DeleteBlob { namespace, key } => {
                let mut live = lock_mutex(
                    &self.live_blobs,
                    "embedded_store_blob_commit",
                    "embedded_live_blobs_poisoned",
                )?;
                if let Some((prev_rel, _)) = live.remove(&(namespace.clone(), key.clone())) {
                    old_rels.push(prev_rel);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn unlink_unreferenced_old_rels(&self, old_rels: Vec<String>) -> Result<()> {
        if old_rels.is_empty() {
            return Ok(());
        }
        let live_rels: BTreeSet<String> = lock_mutex(
            &self.live_blobs,
            "embedded_store_blob_commit",
            "embedded_live_blobs_poisoned",
        )?
        .values()
        .map(|(rel, _)| rel.clone())
        .collect();
        for old_rel in old_rels {
            if !live_rels.contains(&old_rel) {
                let _ = self.io.remove_file_if_present(&old_rel);
            }
        }
        Ok(())
    }

    pub(super) fn flush_pending_blobs_locked(&self) -> Result<()> {
        let mut pending = lock_mutex(
            &self.pending_blob_redo,
            "embedded_store_blob_flush",
            "embedded_pending_blob_redo_poisoned",
        )?;
        let mut old_rels = Vec::new();
        for rec in pending.iter() {
            self.apply_blob_redo_into_live(rec, &mut old_rels)?;
        }
        pending.clear();
        drop(pending);
        self.unlink_unreferenced_old_rels(old_rels)
    }

    fn preflight_wal_blobs_locked(&self, wal: &EmbeddedRedoWal) -> Result<()> {
        let mut planned_by_rel: BTreeMap<String, (&str, &str, &[u8])> = BTreeMap::new();
        for record in &wal.records {
            if let EmbeddedRedoRecord::PutBlob {
                namespace,
                key,
                bytes,
            } = record
            {
                let rel = self.blob_rel_for_content(namespace, key, bytes)?;
                let _ = encode_blob_envelope(namespace, key, bytes)?;
                if let Some((prev_ns, prev_key, prev_bytes)) = planned_by_rel.get(&rel) {
                    if *prev_ns != namespace.as_str()
                        || *prev_key != key.as_str()
                        || *prev_bytes != bytes.as_slice()
                    {
                        return Err(Error::conflict(
                            "embedded_store_address_collision",
                            format!("embedded blob digest collision for {namespace}/{key}"),
                        ));
                    }
                } else {
                    self.verify_blob_path_free_or_identical_locked(
                        &rel,
                        namespace,
                        key,
                        bytes,
                        false,
                        "embedded_store_blob_preflight",
                    )?;
                    planned_by_rel
                        .insert(rel, (namespace.as_str(), key.as_str(), bytes.as_slice()));
                }
            }
        }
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
        let mut generation = lock_mutex(
            &self.root_gate,
            "memory_write_transaction",
            "embedded_root_gate_poisoned",
        )?;
        self.require_current(*generation)?;
        self.flush_pending_blobs_locked()?;
        let wal_rel = self.check_rel(WAL_LOG_FILE)?;
        let limit = self.wal_read_limit();
        let probe_frame = encode_wal_frame(self.snapshot_epoch.load(Ordering::Relaxed), wal)?;
        if probe_frame.len() > limit {
            return Err(store_budget_error(
                "embedded transaction exceeds WAL recovery budget",
            ));
        }
        // Run all blob preflight checks BEFORE pre-checkpoint so a rejected commit
        // never triggers unnecessary compaction or generation churn.
        self.preflight_wal_blobs_locked(wal)?;
        let frame = if lock_mutex(
            &self.wal_stats,
            "memory_write_transaction",
            "embedded_wal_stats_poisoned",
        )?
        .1
        .saturating_add(probe_frame.len())
            > limit
        {
            let state = preimage
                .ok_or_else(|| store_budget_error("embedded WAL exceeds recovery budget"))?;
            let live_snapshot = lock_mutex(
                &self.live_blobs,
                "memory_write_transaction",
                "embedded_live_blobs_poisoned",
            )?
            .clone();
            self.write_snapshot_locked(&mut generation, state.0, &live_snapshot, state.1)?;
            encode_wal_frame(self.snapshot_epoch.load(Ordering::Relaxed), wal)?
        } else {
            probe_frame
        };
        let mut stats = lock_mutex(
            &self.wal_stats,
            "memory_write_transaction",
            "embedded_wal_stats_poisoned",
        )?;
        if let Err(append_error) = self.io.append_file_durable(wal_rel, &frame, self.fsync) {
            if let Err(recovery_error) = self.restore_wal_prefix(wal_rel, stats.1) {
                *generation += 1;
                return Err(recovery_error);
            }
            return Err(append_error);
        }
        *generation += 1;
        self.generation.store(*generation, Ordering::Relaxed);
        stats.0 += 1;
        stats.1 += frame.len();
        drop(stats);
        // WAL is authoritative after append. Never expose blob changes before it.
        let mut old_rels = Vec::new();
        let mut failed_index = None;
        for (i, rec) in wal.records.iter().enumerate() {
            if self.apply_blob_redo_into_live(rec, &mut old_rels).is_err() {
                failed_index = Some(i);
                break;
            }
        }
        if let Some(i) = failed_index {
            let mut pending = lock_mutex(
                &self.pending_blob_redo,
                "memory_write_transaction",
                "embedded_pending_blob_redo_poisoned",
            )?;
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
        } else {
            self.unlink_unreferenced_old_rels(old_rels)?;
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
        let current = lock_mutex(
            &self.wal_stats,
            "atomic_turn_batch",
            "embedded_wal_stats_poisoned",
        )?
        .1;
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
        let mut guard = lock_mutex(
            &self.root_gate,
            "embedded_store_sync",
            "embedded_root_gate_poisoned",
        )?;
        self.require_current(*guard)?;
        self.flush_pending_blobs_locked()?;
        let (frames, bytes) = *lock_mutex(
            &self.wal_stats,
            "embedded_store_sync",
            "embedded_wal_stats_poisoned",
        )?;
        let should = if force {
            frames > 0 || bytes > 0
        } else {
            frames >= WAL_IDLE_CHECKPOINT_FRAMES || bytes >= WAL_IDLE_CHECKPOINT_BYTES
        };
        if !should {
            return Ok(false);
        }
        let live_snapshot = lock_mutex(
            &self.live_blobs,
            "embedded_store_sync",
            "embedded_live_blobs_poisoned",
        )?
        .clone();
        self.write_snapshot_locked(&mut guard, json, &live_snapshot, events)?;
        Ok(true)
    }
}
