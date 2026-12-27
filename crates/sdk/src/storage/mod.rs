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

#[cfg(all(test, feature = "sqlite-store", not(feature = "target-esp")))]
mod sqlite_tests;
#[cfg(all(test, not(feature = "target-esp")))]
mod tests;

#[cfg(not(feature = "target-esp"))]
use std::sync::Arc;
#[cfg(not(feature = "target-esp"))]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
use std::path::Path;

#[cfg(not(feature = "target-esp"))]
use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
#[cfg(not(feature = "target-esp"))]
use bm_core::resource::RuntimeResourceProbe;
#[cfg(not(feature = "target-esp"))]
use bm_core::{Error, Result};
#[cfg(not(feature = "target-esp"))]
use serde_json::Value;

#[cfg(not(feature = "target-esp"))]
use crate::storage::archive::{
    export_scoped_archive, export_scoped_archive_streaming, replace_scoped_archive,
    replace_scoped_archive_streaming, ArchiveStreamProgress, ScopedArchiveFilter,
    ScopedArchivePayload,
};
#[cfg(not(feature = "target-esp"))]
use crate::storage::backend::{DomainMaintenanceHook, StorageBackend, StorageSnapshot};
#[cfg(not(feature = "target-esp"))]
use crate::storage::config::{
    open_runtime_budget_authority, resolve_store_capacity, StoreBackendConfig, StoreBackendKind,
    StoreCapacityBudget,
};
#[cfg(not(feature = "target-esp"))]
use crate::storage::embedded::EmbeddedBackend;
#[cfg(not(feature = "target-esp"))]
use crate::storage::error::{
    SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationReport, StoreMountMode,
    StoreOpenReport,
};
#[cfg(not(feature = "target-esp"))]
use crate::storage::in_memory::InMemoryBackend;
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
use crate::storage::sqlite::SqliteBackend;
#[cfg(not(feature = "target-esp"))]
use crate::storage::types::{StoreSnapshot, WriteBatch, WriteCommitReport};

/// Primary crate-internal storage coordinator over pluggable persistence backends.
#[cfg(not(feature = "target-esp"))]
#[derive(Clone)]
pub(crate) struct MemoryStorage {
    config: StoreBackendConfig,
    budget_authority: Arc<RuntimeBudgetAuthority>,
    backend: Arc<dyn StorageBackend>,
    #[cfg(feature = "sqlite-store")]
    sqlite_backend: Option<Arc<SqliteBackend>>,
}

#[cfg(not(feature = "target-esp"))]
impl MemoryStorage {
    pub(crate) fn open(config: StoreBackendConfig) -> Result<Self> {
        Self::open_with_firmware_resource_probe(config, None)
    }

    pub(crate) fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        firmware_probe: Option<Arc<dyn RuntimeResourceProbe>>,
    ) -> Result<Self> {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let authority = open_runtime_budget_authority(&config, firmware_probe, now_secs)?;
        let capacity = resolve_store_capacity(&authority);
        let mount_mode = resolve_open_mount_mode(&config, &authority, now_secs);

        #[cfg(feature = "sqlite-store")]
        let mut sqlite_backend = None;

        let backend: Arc<dyn StorageBackend> = match config.backend() {
            StoreBackendKind::InMemory => {
                Arc::new(InMemoryBackend::open(&config, capacity, mount_mode)?)
            }
            StoreBackendKind::Embedded => {
                Arc::new(EmbeddedBackend::open(&config, capacity, mount_mode)?)
            }
            StoreBackendKind::Sqlite => {
                #[cfg(feature = "sqlite-store")]
                {
                    let sqlite = Arc::new(SqliteBackend::open(&config, capacity, mount_mode)?);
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
            budget_authority: Arc::new(authority),
            backend,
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
            #[cfg(feature = "sqlite-store")]
            sqlite_backend: None,
        }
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

    pub(crate) fn export_scoped_archive(
        &self,
        filter: &ScopedArchiveFilter,
    ) -> Result<ScopedArchivePayload> {
        let cap = self.capacity();
        self.with_snapshot(|snap| export_scoped_archive(snap, filter, cap))
    }

    pub(crate) fn export_scoped_archive_streaming(
        &self,
        filter: &ScopedArchiveFilter,
        progress: &mut dyn ArchiveStreamProgress,
    ) -> Result<ScopedArchivePayload> {
        let cap = self.capacity();
        self.with_snapshot(|snap| {
            export_scoped_archive_streaming(snap, filter, cap, Some(progress))
        })
    }

    pub(crate) fn replace_scoped_archive(
        &self,
        filter: &ScopedArchiveFilter,
        incoming: ScopedArchivePayload,
        transaction_id: impl Into<String>,
    ) -> Result<usize> {
        replace_scoped_archive(self.backend.as_ref(), filter, incoming, transaction_id)
    }

    pub(crate) fn replace_scoped_archive_streaming(
        &self,
        filter: &ScopedArchiveFilter,
        incoming: ScopedArchivePayload,
        transaction_id: impl Into<String>,
        progress: &mut dyn ArchiveStreamProgress,
    ) -> Result<usize> {
        replace_scoped_archive_streaming(
            self.backend.as_ref(),
            filter,
            incoming,
            transaction_id,
            Some(progress),
        )
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn replace_scope_from_staged_sqlite(
        &self,
        staged_db_path: &Path,
        key_prefix: &str,
        include_private: bool,
        expected_generation: u64,
    ) -> Result<u64> {
        let Some(sqlite) = &self.sqlite_backend else {
            return Err(Error::config_code(
                "storage_archive",
                "staged_sqlite_attach_requires_sqlite_backend",
            ));
        };
        sqlite.replace_scope_from_staged_sqlite(
            staged_db_path,
            key_prefix,
            include_private,
            expected_generation,
        )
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

    pub(crate) fn compact_sqlite(&self) -> Result<SqliteCompactionReport> {
        self.backend.compact_sqlite()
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
    let existing_nonempty = config
        .data_path()
        .is_some_and(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false));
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
