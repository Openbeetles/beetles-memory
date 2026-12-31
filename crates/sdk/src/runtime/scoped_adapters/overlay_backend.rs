//! Multi-commit atomic write overlay over `MemoryStorage` (`ScopedStoragePlatform::with_atomic_write`).
//!
//! Stages arbitrary sequences of reads and inner `WriteBatch` commits against a pinned base
//! generation, enforces read-your-own-writes isolation, multi-receipt idempotency, strict
//! privilege merging, and flushes ONE atomic outer `WriteBatch` with `expected_generation`.

use std::sync::{Arc, Mutex};

use bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::{
    enforce_receipt_quota, evaluate_existing_idempotency, sha256_bytes, validate_write_batch,
    DomainMaintenanceHook, StorageBackend, StorageSnapshot, STORAGE_TX_STAGE,
};
use crate::storage::config::StoreCapacityBudget;
use crate::storage::error::{
    lock_mutex, SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationReport,
    StoreMutationBudgetReport, StoreOpenReport,
};
use crate::storage::types::{
    Mutation, Precondition, StoreSnapshot, WriteBatch, WriteCommitReport, WritePrivilege,
};
use crate::storage::MemoryStorage;

use super::overlay_snapshot::{OverlaySnapshot, OverlayState};
use super::{next_event_id, ScopedStoragePlatform};

const OVERLAY_STAGE: &str = "overlay_atomic_write";

fn merge_overlay_privilege(a: WritePrivilege, b: WritePrivilege) -> Result<WritePrivilege> {
    use WritePrivilege::*;
    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    if matches!((a, b), (NonproductionTamper, _) | (_, NonproductionTamper)) {
        return Ok(NonproductionTamper);
    }
    match (a, b) {
        (Standard, p) | (p, Standard) => Ok(p),
        (x, y) if x == y => Ok(x),
        (Retirement, _) | (_, Retirement) => Ok(Retirement),
        _ => Err(Error::config_code(
            OVERLAY_STAGE,
            "incompatible_overlay_privilege_scopes",
        )),
    }
}

fn merge_base_precondition(target: &mut Vec<Precondition>, next: Precondition) -> Result<()> {
    match &next {
        Precondition::JsonAbsent { namespace, key }
        | Precondition::JsonExact { namespace, key, .. } => {
            if let Some(existing) = target.iter().find(|p| match p {
                Precondition::JsonAbsent {
                    namespace: ns,
                    key: k,
                }
                | Precondition::JsonExact {
                    namespace: ns,
                    key: k,
                    ..
                } => ns == namespace && k == key,
                _ => false,
            }) {
                if existing != &next {
                    return Err(Error::conflict(
                        OVERLAY_STAGE,
                        format!("conflicting overlay preconditions for {namespace}/{key}"),
                    ));
                }
                return Ok(());
            }
        }
        Precondition::BlobAbsent { namespace, key }
        | Precondition::BlobExactSha256 { namespace, key, .. } => {
            if let Some(existing) = target.iter().find(|p| match p {
                Precondition::BlobAbsent {
                    namespace: ns,
                    key: k,
                }
                | Precondition::BlobExactSha256 {
                    namespace: ns,
                    key: k,
                    ..
                } => ns == namespace && k == key,
                _ => false,
            }) {
                if existing != &next {
                    return Err(Error::conflict(
                        OVERLAY_STAGE,
                        format!("conflicting overlay blob preconditions for {namespace}/{key}"),
                    ));
                }
                return Ok(());
            }
        }
        Precondition::JsonPrefixCount {
            namespace, prefix, ..
        } => {
            if let Some(existing) = target.iter().find(|p| match p {
                Precondition::JsonPrefixCount {
                    namespace: ns,
                    prefix: pfx,
                    ..
                } => ns == namespace && pfx == prefix,
                _ => false,
            }) {
                if existing != &next {
                    return Err(Error::conflict(
                        OVERLAY_STAGE,
                        format!(
                            "conflicting overlay prefix preconditions for {namespace}/{prefix}"
                        ),
                    ));
                }
                return Ok(());
            }
        }
    }
    target.push(next);
    Ok(())
}

pub(crate) struct OverlayStorageBackend {
    base: MemoryStorage,
    base_generation: u64,
    open_report: StoreOpenReport,
    capacity: StoreCapacityBudget,
    state: Arc<Mutex<OverlayState>>,
}

impl OverlayStorageBackend {
    fn new(base: MemoryStorage, base_generation: u64) -> (Self, Arc<Mutex<OverlayState>>) {
        let state = Arc::new(Mutex::new(OverlayState::default()));
        let backend = Self {
            open_report: base.open_report().clone(),
            capacity: base.capacity(),
            base,
            base_generation,
            state: Arc::clone(&state),
        };
        (backend, state)
    }
}

impl StorageBackend for OverlayStorageBackend {
    fn open_report(&self) -> &StoreOpenReport {
        &self.open_report
    }

    fn is_read_only_capacity(&self) -> bool {
        self.base.is_read_only_capacity()
    }

    fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()> {
        let cloned = lock_mutex(&self.state, OVERLAY_STAGE, "overlay_lock_poisoned")?.clone();
        self.base.with_snapshot(|base_snap| {
            if base_snap.generation()? != self.base_generation {
                return Err(Error::conflict_code(
                    OVERLAY_STAGE,
                    "overlay_generation_mismatch",
                ));
            }
            let snap = OverlaySnapshot {
                base: base_snap,
                base_generation: self.base_generation,
                overlay: cloned.clone(),
            };
            f(&snap)
        })
    }

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        validate_write_batch(&batch, self.capacity)?;
        if batch
            .expected_generation
            .is_some_and(|expected| expected != self.base_generation)
        {
            return Err(Error::conflict_code(
                OVERLAY_STAGE,
                "overlay_generation_mismatch",
            ));
        }

        self.base.with_snapshot(|base_snap| {
            if base_snap.generation()? != self.base_generation {
                return Err(Error::conflict_code(
                    OVERLAY_STAGE,
                    "overlay_generation_mismatch",
                ));
            }
            let mut state = lock_mutex(&self.state, OVERLAY_STAGE, "overlay_lock_poisoned")?;
            let next_privilege = merge_overlay_privilege(state.privilege, batch.privilege)?;

            // 1. Evaluate idempotency against the merged overlay+base view.
            let mut staged_idem_receipt: Option<(String, Value)> = None;
            if let Some(idem) = &batch.idempotency {
                if state.json.contains_key(&(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    idem.receipt_storage_key.clone(),
                )) {
                    let existing = state.get_merged_json(
                        base_snap,
                        MEMORY_MUTATION_RECEIPT_NAMESPACE,
                        &idem.receipt_storage_key,
                    )?;
                    if let Some(replayed) = evaluate_existing_idempotency(existing.as_ref(), idem)?
                    {
                        return Ok(WriteCommitReport {
                            transaction_id: batch.transaction_id,
                            applied_mutations: 0,
                            replayed_receipt: Some(replayed),
                            generation: self.base_generation,
                            budget: StoreMutationBudgetReport::default(),
                        });
                    }
                    return Err(Error::invalid_input(
                        OVERLAY_STAGE,
                        "cannot attach idempotency receipt to key already mutated in overlay",
                    ));
                }
                let existing = state.get_merged_json(
                    base_snap,
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &idem.receipt_storage_key,
                )?;
                if let Some(replayed) = evaluate_existing_idempotency(existing.as_ref(), idem)? {
                    return Ok(WriteCommitReport {
                        transaction_id: batch.transaction_id,
                        applied_mutations: 0,
                        replayed_receipt: Some(replayed),
                        generation: self.base_generation,
                        budget: StoreMutationBudgetReport::default(),
                    });
                }
                let existing_count = state
                    .list_merged_json_prefix(base_snap, MEMORY_MUTATION_RECEIPT_NAMESPACE, "")?
                    .len();
                enforce_receipt_quota(existing_count, idem)?;
                let receipt_val = serde_json::to_value(&idem.receipt)
                    .map_err(|e| Error::config(OVERLAY_STAGE, e.to_string()))?;
                staged_idem_receipt = Some((idem.receipt_storage_key.clone(), receipt_val));
            }

            // 2. Validate every precondition against the current merged view & collect base fences.
            let mut new_base_preconditions = Vec::new();
            for pre in &batch.preconditions {
                match pre {
                    Precondition::JsonAbsent { namespace, key } => {
                        if state.get_merged_json(base_snap, namespace, key)?.is_some() {
                            return Err(Error::conflict_code(
                                OVERLAY_STAGE,
                                "precondition_json_absent_failed",
                            ));
                        }
                        if !state.has_json_key(namespace, key) {
                            new_base_preconditions.push(pre.clone());
                        }
                    }
                    Precondition::JsonExact {
                        namespace,
                        key,
                        expected,
                    } => {
                        if state.get_merged_json(base_snap, namespace, key)?.as_ref()
                            != Some(expected)
                        {
                            return Err(Error::conflict_code(
                                OVERLAY_STAGE,
                                "precondition_json_exact_failed",
                            ));
                        }
                        if !state.has_json_key(namespace, key) {
                            new_base_preconditions.push(pre.clone());
                        }
                    }
                    Precondition::JsonPrefixCount {
                        namespace,
                        prefix,
                        expected_count,
                    } => {
                        let actual = state
                            .list_merged_json_prefix(base_snap, namespace, prefix)?
                            .len();
                        if actual != *expected_count {
                            return Err(Error::conflict_code(
                                OVERLAY_STAGE,
                                "precondition_json_prefix_count_failed",
                            ));
                        }
                        if !state.has_json_overlay_for_prefix(namespace, prefix) {
                            new_base_preconditions.push(pre.clone());
                        }
                    }
                    Precondition::BlobAbsent { namespace, key } => {
                        if state.get_merged_blob(base_snap, namespace, key)?.is_some() {
                            return Err(Error::conflict_code(
                                OVERLAY_STAGE,
                                "precondition_blob_absent_failed",
                            ));
                        }
                        if !state.blobs.contains_key(&(namespace.clone(), key.clone())) {
                            new_base_preconditions.push(pre.clone());
                        }
                    }
                    Precondition::BlobExactSha256 {
                        namespace,
                        key,
                        expected_sha256,
                    } => {
                        let ok = state
                            .get_merged_blob(base_snap, namespace, key)?
                            .is_some_and(|b| sha256_bytes(&b) == *expected_sha256);
                        if !ok {
                            return Err(Error::conflict_code(
                                OVERLAY_STAGE,
                                "precondition_blob_exact_failed",
                            ));
                        }
                        if !state.blobs.contains_key(&(namespace.clone(), key.clone())) {
                            new_base_preconditions.push(pre.clone());
                        }
                    }
                }
            }

            // 3. Reject conflicting mutations against any staged idempotency receipt, duplicate
            //    event IDs, and missing targets for strict DeleteJson / DeleteBlob.
            let mut if_present_exists = Vec::with_capacity(batch.mutations.len());
            for mutation in &batch.mutations {
                let mut exists_flag = true;
                match mutation {
                    Mutation::PutJson { namespace, key, .. }
                    | Mutation::DeleteJson { namespace, key }
                    | Mutation::DeleteJsonIfPresent { namespace, key }
                        if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE
                            && state.staged_receipt_keys.contains(key) =>
                    {
                        return Err(Error::invalid_input(
                            OVERLAY_STAGE,
                            "cannot overwrite or delete staged idempotency receipt",
                        ));
                    }
                    Mutation::DeleteJson { namespace, key } => {
                        if state.get_merged_json(base_snap, namespace, key)?.is_none() {
                            return Err(Error::config_code(
                                STORAGE_TX_STAGE,
                                "delete_json_target_missing",
                            ));
                        }
                    }
                    Mutation::DeleteJsonIfPresent { namespace, key } => {
                        exists_flag = state.get_merged_json(base_snap, namespace, key)?.is_some();
                    }
                    Mutation::DeleteBlob { namespace, key } => {
                        if state.get_merged_blob(base_snap, namespace, key)?.is_none() {
                            return Err(Error::config_code(
                                STORAGE_TX_STAGE,
                                "delete_blob_target_missing",
                            ));
                        }
                    }
                    Mutation::DeleteBlobIfPresent { namespace, key } => {
                        exists_flag = state.get_merged_blob(base_snap, namespace, key)?.is_some();
                    }
                    Mutation::AppendEvent(ev) if state.event_ids.contains(&ev.event_id) => {
                        return Err(Error::invalid_input(
                            OVERLAY_STAGE,
                            format!("duplicate event_id {} across overlay commits", ev.event_id),
                        ));
                    }
                    _ => {}
                }
                if_present_exists.push(exists_flag);
            }

            // 4. Dry-run base precondition merging before mutating state so failures stay atomic.
            let mut merged_preconditions = state.base_preconditions.clone();
            for pre in new_base_preconditions {
                merge_base_precondition(&mut merged_preconditions, pre)?;
            }
            if let Some((ref key, _)) = staged_idem_receipt {
                merge_base_precondition(
                    &mut merged_preconditions,
                    Precondition::JsonAbsent {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: key.clone(),
                    },
                )?;
            }

            // 5. Commit all validated changes into overlay state (all receipts staged uniformly).
            state.base_preconditions = merged_preconditions;
            state.privilege = next_privilege;
            state.tx_ids.push(batch.transaction_id.clone());

            if let Some((key, val)) = staged_idem_receipt {
                state.staged_receipt_keys.insert(key.clone());
                state.json.insert(
                    (MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(), key),
                    Some(val),
                );
            }

            let mut applied = 0usize;
            for (mutation, existed) in batch.mutations.into_iter().zip(if_present_exists) {
                match mutation {
                    Mutation::PutJson {
                        namespace,
                        key,
                        value,
                    } => {
                        state.json.insert((namespace, key), Some(value));
                        applied += 1;
                    }
                    Mutation::DeleteJson { namespace, key } => {
                        state.json.insert((namespace, key), None);
                        applied += 1;
                    }
                    Mutation::DeleteJsonIfPresent { namespace, key } => {
                        if existed {
                            state.json.insert((namespace, key), None);
                            applied += 1;
                        }
                    }
                    Mutation::PutBlob {
                        namespace,
                        key,
                        bytes,
                    } => {
                        state.blobs.insert((namespace, key), Some(bytes));
                        applied += 1;
                    }
                    Mutation::DeleteBlob { namespace, key } => {
                        state.blobs.insert((namespace, key), None);
                        applied += 1;
                    }
                    Mutation::DeleteBlobIfPresent { namespace, key } => {
                        if existed {
                            state.blobs.insert((namespace, key), None);
                            applied += 1;
                        }
                    }
                    Mutation::AppendEvent(ev) => {
                        state.event_ids.insert(ev.event_id.clone());
                        state.events.push(ev);
                        applied += 1;
                    }
                    Mutation::DeleteEventIfPresent { event_id } => {
                        state.event_ids.remove(&event_id);
                        state.events.retain(|ev| ev.event_id != event_id);
                        state.deleted_event_ids.insert(event_id);
                        applied += 1;
                    }
                }
            }

            Ok(WriteCommitReport {
                transaction_id: batch.transaction_id,
                applied_mutations: applied,
                replayed_receipt: None,
                generation: self.base_generation,
                budget: StoreMutationBudgetReport::default(),
            })
        })
    }

    fn replace_snapshot(&self, _snapshot: StoreSnapshot) -> Result<()> {
        Err(Error::config_code(
            OVERLAY_STAGE,
            "unsupported_inside_atomic_write",
        ))
    }

    fn verify_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        Err(Error::config_code(
            OVERLAY_STAGE,
            "unsupported_inside_atomic_write",
        ))
    }

    fn repair_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        Err(Error::config_code(
            OVERLAY_STAGE,
            "unsupported_inside_atomic_write",
        ))
    }

    fn compact_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteCompactionReport> {
        Err(Error::config_code(
            OVERLAY_STAGE,
            "unsupported_inside_atomic_write",
        ))
    }
}

impl ScopedStoragePlatform {
    /// Executes `plan` against a snapshot-isolated write overlay and flushes all staged
    /// commits atomically in ONE outer `WriteBatch` pinned to `base_generation`.
    pub(crate) fn with_atomic_write<T>(
        &self,
        stage: &'static str,
        plan: impl FnOnce(ScopedStoragePlatform) -> Result<T>,
    ) -> Result<T> {
        let _guard = self.lock_transaction(stage)?;
        let base_generation = self.storage.with_snapshot(|snap| snap.generation())?;
        let (overlay_backend, shared_state) =
            OverlayStorageBackend::new(self.storage.clone(), base_generation);
        let overlay_storage = MemoryStorage::from_backend(
            self.config().clone(),
            self.runtime_budget_authority(),
            Arc::new(overlay_backend),
        );
        let child = ScopedStoragePlatform {
            storage: overlay_storage,
            subject_authority: self.subject_authority.clone(),
            event_scope: self.event_scope.clone(),
            transaction_mutex: Arc::new(Mutex::new(())),
            learning_wake_registry: Arc::default(),
            governance_current_binding: Arc::clone(&self.governance_current_binding),
            mount_cursor_seed: Arc::clone(&self.mount_cursor_seed),
            _sqlite_mount_guard: self._sqlite_mount_guard.clone(),
        };

        let output = plan(child)?;
        let staged = lock_mutex(&shared_state, stage, "overlay_lock_poisoned")?.clone();
        if staged.is_empty() {
            return Ok(output);
        }

        let tx_id = if staged.tx_ids.len() == 1 {
            staged.tx_ids[0].clone()
        } else {
            next_event_id(&format!("atomic-{stage}"))
        };
        // Keep final_batch.idempotency = None so every backend unconditionally enforces
        // expected_generation == base_generation and all base preconditions (including
        // JsonAbsent on every staged receipt key) instead of short-circuiting on replay.
        let mut final_batch = WriteBatch::new(tx_id)
            .with_privilege(staged.privilege)
            .with_expected_generation(base_generation);
        final_batch.preconditions = staged.base_preconditions;

        for ((namespace, key), value) in staged.json {
            match value {
                Some(v) => final_batch.mutations.push(Mutation::PutJson {
                    namespace,
                    key,
                    value: v,
                }),
                None => final_batch
                    .mutations
                    .push(Mutation::DeleteJsonIfPresent { namespace, key }),
            }
        }
        for ((namespace, key), bytes) in staged.blobs {
            match bytes {
                Some(b) => final_batch.mutations.push(Mutation::PutBlob {
                    namespace,
                    key,
                    bytes: b,
                }),
                None => final_batch
                    .mutations
                    .push(Mutation::DeleteBlobIfPresent { namespace, key }),
            }
        }
        for event_id in staged.deleted_event_ids {
            final_batch
                .mutations
                .push(Mutation::DeleteEventIfPresent { event_id });
        }
        for event in staged.events {
            final_batch.mutations.push(Mutation::AppendEvent(event));
        }

        self.storage.commit(final_batch)?;
        Ok(output)
    }
}
