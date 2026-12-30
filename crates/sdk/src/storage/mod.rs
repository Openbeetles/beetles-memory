//! Clean, pure persistence layer (`crates/sdk/src/storage/`).
//!
//! Zero reverse dependencies on `crate::runtime`, `crate::learning`, or `crate::ops`.
//! Under `target-esp`, compiles only lightweight config/error/types/schema and `embedded::{storage_io, vfs}`.

#[cfg(not(feature = "target-esp"))]
pub(crate) mod archive;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod backend;
pub(crate) mod config;
pub(crate) mod embedded;
pub(crate) mod error;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod in_memory;
pub(crate) mod schema;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
pub(crate) mod sqlite;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod transcript_index;
pub(crate) mod types;

#[cfg(all(test, not(feature = "target-esp")))]
mod offline_tests;
#[cfg(all(test, feature = "sqlite-store", not(feature = "target-esp")))]
mod r_batch3_sqlite_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod r_batch3_tests;
#[cfg(all(test, feature = "sqlite-store", not(feature = "target-esp")))]
mod sqlite_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod tests;

#[cfg(not(feature = "target-esp"))]
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
#[cfg(not(feature = "target-esp"))]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
use std::path::Path;

#[cfg(not(feature = "target-esp"))]
use bm_core::{
    budget::{RuntimeBudgetAuthority, RuntimeBudgetReport},
    feature_gate::TargetFeature,
    resource::RuntimeResourceProbe,
    Error, Result,
};
#[cfg(not(feature = "target-esp"))]
use serde_json::Value;

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
use self::sqlite::SqliteBackend;
#[cfg(not(feature = "target-esp"))]
use self::{
    backend::{DomainMaintenanceHook, StorageBackend, StorageSnapshot},
    config::{
        open_runtime_budget_authority, resolve_store_capacity, StoreBackendConfig,
        StoreBackendKind, StoreCapacityBudget,
    },
    embedded::EmbeddedBackend,
    error::{
        SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationReport, StoreMountMode,
        StoreOpenReport,
    },
    in_memory::InMemoryBackend,
    types::{StoreSnapshot, WriteBatch, WriteCommitReport},
};

#[cfg(not(feature = "target-esp"))]
static NEXT_MOUNTED_ENGINE_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub(crate) struct NonproductionStorePreparation {
    config: StoreBackendConfig,
    authority: RuntimeBudgetAuthority,
    runtime_budget: RuntimeBudgetReport,
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
impl NonproductionStorePreparation {
    pub(crate) fn runtime_budget(&self) -> &RuntimeBudgetReport {
        &self.runtime_budget
    }

    pub(crate) fn open_with_benchmark_store_capacity(
        self,
        capacity: bm_core::budget::StoreRuntimeBudget,
    ) -> Result<MemoryStorage> {
        let floor = self.runtime_budget.store_budget;
        if capacity.kv_max_entries < floor.kv_max_entries
            || capacity.blob_max_bytes < floor.blob_max_bytes
            || capacity.event_log_max_items < floor.event_log_max_items
            || capacity.snapshot_max_bytes < floor.snapshot_max_bytes
            || capacity.import_max_bytes < floor.import_max_bytes
            || capacity.export_max_bytes < floor.export_max_bytes
        {
            return Err(Error::config_code(
                "runtime_budget_benchmark_capacity",
                "capacity_is_below_runtime_store_budget",
            ));
        }
        let now_secs = unix_secs_now();
        let cap = StoreCapacityBudget::from_runtime_budget(capacity);
        let mount_mode = resolve_open_mount_mode(&self.config, &self.authority, now_secs);
        MemoryStorage::build_from_authority(self.config, self.authority, cap, mount_mode, now_secs)
    }
}

#[cfg(not(feature = "target-esp"))]
fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Primary crate-internal storage coordinator over pluggable persistence backends.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone)]
pub(crate) struct MemoryStorage {
    config: StoreBackendConfig,
    budget_authority: Arc<RuntimeBudgetAuthority>,
    backend: Arc<dyn StorageBackend>,
    mounted_engine_id: u64,
    #[cfg(feature = "sqlite-store")]
    sqlite_backend: Option<Arc<SqliteBackend>>,
}

#[cfg(not(feature = "target-esp"))]
impl MemoryStorage {
    pub(crate) fn open(config: StoreBackendConfig) -> Result<Self> {
        Self::open_with_firmware_resource_probe(config, None)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn prepare_for_nonproduction_harness(
        config: StoreBackendConfig,
    ) -> Result<NonproductionStorePreparation> {
        let now_secs = unix_secs_now();
        let authority = open_runtime_budget_authority(&config, None, now_secs)?;
        let runtime_budget = authority.current_report(now_secs);
        Ok(NonproductionStorePreparation {
            config,
            authority,
            runtime_budget,
        })
    }

    pub(crate) fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        firmware_probe: Option<Arc<dyn RuntimeResourceProbe>>,
    ) -> Result<Self> {
        let now_secs = unix_secs_now();
        let authority = open_runtime_budget_authority(&config, firmware_probe, now_secs)?;
        let capacity = resolve_store_capacity(&authority);
        let mount_mode = resolve_open_mount_mode(&config, &authority, now_secs);
        Self::build_from_authority(config, authority, capacity, mount_mode, now_secs)
    }

    fn build_from_authority(
        config: StoreBackendConfig,
        authority: RuntimeBudgetAuthority,
        capacity: StoreCapacityBudget,
        mount_mode: StoreMountMode,
        now_secs: u64,
    ) -> Result<Self> {
        let budget_authority = Arc::new(authority);
        #[cfg(feature = "sqlite-store")]
        let mut sqlite_backend = None;

        let backend: Arc<dyn StorageBackend> = match config.backend() {
            StoreBackendKind::InMemory => {
                let report = budget_authority.current_report(now_secs);
                let cap_ev = config.profile().target() == TargetFeature::Esp
                    || report
                        .limited_by
                        .iter()
                        .any(|r| r == "nonproduction_store_budget_limit");
                Arc::new(InMemoryBackend::open(
                    &config,
                    capacity,
                    mount_mode,
                    cap_ev,
                    Arc::clone(&budget_authority),
                )?)
            }
            StoreBackendKind::Embedded => {
                Arc::new(EmbeddedBackend::open(&config, capacity, mount_mode)?)
            }
            StoreBackendKind::Sqlite => {
                #[cfg(feature = "sqlite-store")]
                {
                    let sqlite = Arc::new(SqliteBackend::open(
                        &config,
                        capacity,
                        mount_mode,
                        Arc::clone(&budget_authority),
                    )?);
                    sqlite_backend = Some(Arc::clone(&sqlite));
                    sqlite
                }
                #[cfg(not(feature = "sqlite-store"))]
                {
                    return Err(Error::config_code(
                        "storage_open",
                        "sqlite_store_feature_disabled",
                    ));
                }
            }
        };

        Ok(Self {
            config,
            budget_authority,
            backend,
            mounted_engine_id: NEXT_MOUNTED_ENGINE_ID.fetch_add(1, Ordering::Relaxed),
            #[cfg(feature = "sqlite-store")]
            sqlite_backend,
        })
    }

    /// Wraps a virtual/overlaid `StorageBackend` (intentionally sets `sqlite_backend: None` so
    /// staged SQLite ATTACH cannot bypass an overlay).
    pub(crate) fn from_backend(
        config: StoreBackendConfig,
        budget_authority: Arc<RuntimeBudgetAuthority>,
        backend: Arc<dyn StorageBackend>,
    ) -> Self {
        Self {
            config,
            budget_authority,
            backend,
            mounted_engine_id: NEXT_MOUNTED_ENGINE_ID.fetch_add(1, Ordering::Relaxed),
            #[cfg(feature = "sqlite-store")]
            sqlite_backend: None,
        }
    }

    pub(crate) fn mounted_engine_id(&self) -> u64 {
        self.mounted_engine_id
    }

    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn backend(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.backend)
    }

    pub(crate) fn shares_engine_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.backend, &other.backend)
    }

    pub(crate) fn config(&self) -> &StoreBackendConfig {
        &self.config
    }

    pub(crate) fn open_report(&self) -> &StoreOpenReport {
        self.backend.open_report()
    }

    pub(crate) fn is_read_only_capacity(&self) -> bool {
        self.backend.is_read_only_capacity()
    }

    pub(crate) fn capacity(&self) -> StoreCapacityBudget {
        self.backend.capacity()
    }

    pub(crate) fn runtime_budget_authority(&self) -> Arc<RuntimeBudgetAuthority> {
        Arc::clone(&self.budget_authority)
    }

    pub(crate) fn runtime_budget(&self, now_secs: u64) -> RuntimeBudgetReport {
        self.budget_authority.current_report(now_secs)
    }

    pub(crate) fn with_snapshot<T>(
        &self,
        f: impl FnOnce(&dyn StorageSnapshot) -> Result<T>,
    ) -> Result<T> {
        let mut f = Some(f);
        let mut result: Option<T> = None;
        self.backend.with_snapshot(&mut |snap| {
            let func = f.take().expect("snapshot closure called once");
            result = Some(func(snap)?);
            Ok(())
        })?;
        Ok(result.expect("snapshot closure produced output"))
    }

    pub(crate) fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.with_snapshot(|snap| snap.get_json(namespace, key))
    }

    pub(crate) fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.with_snapshot(|snap| snap.get_blob(namespace, key))
    }

    pub(crate) fn list_json_prefix(
        &self,
        namespace: &str,
        prefix: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.with_snapshot(|snap| snap.list_json_prefix(namespace, prefix))
    }

    pub(crate) fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        self.backend.commit(batch)
    }

    pub(crate) fn export_snapshot(&self) -> Result<StoreSnapshot> {
        self.with_snapshot(|snap| snap.export_snapshot())
    }

    pub(crate) fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        self.backend.replace_snapshot(snapshot)
    }

    #[cfg(feature = "sqlite-store")]
    fn require_sqlite(&self, code: &'static str) -> Result<&SqliteBackend> {
        self.sqlite_backend
            .as_deref()
            .ok_or_else(|| Error::config_code("storage_archive", code))
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    pub(crate) fn replace_exact_scope_from_staged_sqlite(
        &self,
        staged_db_path: &Path,
        spec: &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec<'_>,
    ) -> Result<crate::storage::sqlite::archive_swap::ExactScopeSwapReport> {
        self.require_sqlite("staged_sqlite_attach_requires_sqlite_backend")?
            .replace_exact_scope_from_staged_sqlite(staged_db_path, spec)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn replace_exact_scope_from_staged_sqlite_with_guard(
        &self,
        staged_db_path: &Path,
        spec: &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec<'_>,
        before_publish: impl FnOnce() -> Result<()>,
    ) -> Result<crate::storage::sqlite::archive_swap::ExactScopeSwapReport> {
        self.require_sqlite("staged_sqlite_attach_requires_sqlite_backend")?
            .replace_exact_scope_from_staged_sqlite_with_guard(staged_db_path, spec, before_publish)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn run_sqlite_if_generation_matches<T>(
        &self,
        expected_generation: u64,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.require_sqlite("sqlite_store_required")?
            .run_if_generation_matches(expected_generation, f)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn read_sqlite_events_page(
        &self,
        after_seq: u64,
        max_bytes: usize,
        max_items: usize,
    ) -> Result<(Vec<(u64, crate::storage::types::MemoryStoreEvent)>, bool)> {
        self.require_sqlite("sqlite_store_required")?
            .read_events_page(after_seq, max_bytes, max_items)
    }

    pub(crate) fn verify_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        self.backend.verify_sqlite(domain_hook)
    }

    pub(crate) fn verify_sqlite_offline(
        config: &StoreBackendConfig,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        #[cfg(feature = "sqlite-store")]
        {
            crate::storage::sqlite::maintenance::verify_sqlite_offline(config, domain_hook)
        }
        #[cfg(not(feature = "sqlite-store"))]
        {
            let _ = (config, domain_hook);
            Err(Error::config_code(
                "storage_maintenance",
                "sqlite_store_feature_disabled",
            ))
        }
    }

    pub(crate) fn repair_sqlite(
        &self,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        self.backend.repair_sqlite(domain_hook)
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    pub(crate) fn repair_sqlite_offline(
        config: &StoreBackendConfig,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        #[cfg(feature = "sqlite-store")]
        {
            if config.backend() != StoreBackendKind::Sqlite {
                return Err(Error::config_code(
                    "storage_maintenance",
                    "sqlite_store_required",
                ));
            }
            let path = config
                .data_path()
                .ok_or_else(|| Error::config_code("storage_maintenance", "sqlite_path_missing"))?;
            crate::storage::sqlite::preflight::preflight_sqlite_existing(
                path,
                crate::storage::sqlite::preflight::SqlitePreflightMode::OfflineMaintenance,
            )?;
            Self::open(config.clone())?.repair_sqlite(domain_hook)
        }
        #[cfg(not(feature = "sqlite-store"))]
        {
            let _ = (config, domain_hook);
            Err(Error::config_code(
                "storage_maintenance",
                "sqlite_store_feature_disabled",
            ))
        }
    }

    pub(crate) fn compact_sqlite(&self) -> Result<SqliteCompactionReport> {
        self.backend.compact_sqlite()
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    pub(crate) fn compact_sqlite_offline(
        config: &StoreBackendConfig,
        domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteCompactionReport> {
        #[cfg(feature = "sqlite-store")]
        {
            if config.backend() != StoreBackendKind::Sqlite {
                return Err(Error::config_code(
                    "storage_maintenance",
                    "sqlite_store_required",
                ));
            }
            let path = config
                .data_path()
                .ok_or_else(|| Error::config_code("storage_maintenance", "sqlite_path_missing"))?;
            crate::storage::sqlite::preflight::preflight_sqlite_existing(
                path,
                crate::storage::sqlite::preflight::SqlitePreflightMode::OfflineMaintenance,
            )?;
            let storage = Self::open(config.clone())?;
            let report = storage.verify_sqlite(domain_hook)?;
            if !report.is_valid() {
                return Err(Error::config_code(
                    "storage_sqlite_maintenance",
                    "sqlite_compaction_requires_verified_store",
                ));
            }
            storage.compact_sqlite()
        }
        #[cfg(not(feature = "sqlite-store"))]
        {
            let _ = (config, domain_hook);
            Err(Error::config_code(
                "storage_maintenance",
                "sqlite_store_feature_disabled",
            ))
        }
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    pub(crate) fn test_drain_sqlite_read_pool(&self) -> Result<()> {
        if let Some(sqlite) = &self.sqlite_backend {
            sqlite.test_drain_read_pool()?;
        }
        Ok(())
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    pub(crate) fn test_query_sqlite_pragma_i64(&self, pragma: &str) -> Result<i64> {
        let sqlite = self
            .sqlite_backend
            .as_ref()
            .ok_or_else(|| Error::config_code("storage_test", "not_sqlite"))?;
        sqlite.test_query_writer_pragma_i64(pragma)
    }
}

#[cfg(not(feature = "target-esp"))]
fn resolve_open_mount_mode(
    config: &StoreBackendConfig,
    authority: &RuntimeBudgetAuthority,
    now_secs: u64,
) -> StoreMountMode {
    if config.backend() != StoreBackendKind::Sqlite {
        return StoreMountMode::ReadWrite;
    }
    let existing_nonempty = config.data_path().is_some_and(|p| {
        std::fs::symlink_metadata(p)
            .map(|m| m.file_type().is_file() && m.len() > 0)
            .unwrap_or(false)
    });
    if !existing_nonempty {
        return StoreMountMode::ReadWrite;
    }
    let report = authority.current_report(now_secs);
    if report
        .filesystem_headroom
        .is_none_or(|h| h.writable_growth_bytes == 0)
    {
        StoreMountMode::ReadOnlyCapacity
    } else {
        StoreMountMode::ReadWrite
    }
}
