use crate::runtime::metric_events::StoreMetricEventSourceRead;
use crate::StorePlatform;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use crate::{Result, RuntimeBudgetLease};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bm_core::budget::RuntimeBudgetReport;
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
use bm_core::budget::StoreRuntimeBudget;
use bm_core::metrics::RuntimeMetricEvidenceSummary;
use bm_core::resource::RuntimeResourceProbe;
use bm_core::Error;

pub use crate::storage::config::{
    profile_memory_system_kind, StoreBackendConfig, StoreBackendKind, StoreCapacityBudget,
    StorePathBudget,
};
pub use crate::storage::embedded::storage_io::{
    DefaultVfsStorageIo, EmbeddedFileWriteCost, EmbeddedStorageIo,
};
pub use crate::storage::error::{
    SqliteJournalMode, SqliteOpenObservation, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport, StoreMountMode, StoreOpenReport, StoreRepairReport,
};
use crate::storage::types::MemoryStoreEvent;
#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
use crate::storage::NonproductionStorePreparation as StorageNonproductionPreparation;

/// Opaque host capability for a Beetle Memory store.
///
/// The handle can be opened, cloned, and passed to [`crate::MemoryRuntimeBuilder`]. It does not
/// expose persistence engines, physical snapshots, mutation batches, or writable store traits.
#[derive(Clone)]
pub struct MemoryStoreHandle {
    inner: StorePlatform,
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub struct ReplayStoreHarness<'a> {
    platform: &'a StorePlatform,
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
pub struct NonproductionStorePreparation {
    inner: StorageNonproductionPreparation,
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
impl NonproductionStorePreparation {
    pub fn runtime_budget(&self) -> &RuntimeBudgetReport {
        self.inner.runtime_budget()
    }

    pub fn open_with_benchmark_store_capacity(
        self,
        capacity: StoreRuntimeBudget,
    ) -> Result<MemoryStoreHandle> {
        let storage = self.inner.open_with_benchmark_store_capacity(capacity)?;
        let inner = crate::runtime::scoped_adapters::ScopedStoragePlatform::from_storage(storage)?;
        Ok(MemoryStoreHandle { inner })
    }
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
impl std::ops::Deref for ReplayStoreHarness<'_> {
    type Target = StorePlatform;

    fn deref(&self) -> &Self::Target {
        self.platform
    }
}

#[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
impl ReplayStoreHarness<'_> {
    pub(crate) fn new(platform: &StorePlatform) -> ReplayStoreHarness<'_> {
        ReplayStoreHarness { platform }
    }
}

pub(crate) mod sharing;

impl MemoryStoreHandle {
    /// Trusted local administration only. Do not forward store handles to remote callers.
    pub fn subject_authority_root(
        &self,
        space_id: &str,
    ) -> Result<Option<crate::SubjectAuthorityRoot>> {
        self.inner.subject_authority_root(space_id)
    }

    /// Provisions a new space. An existing root is never overwritten.
    pub fn initialize_subject_registry(
        &self,
        registry: crate::SubjectRegistry,
    ) -> Result<crate::SubjectAuthorityRoot> {
        self.inner.initialize_subject_registry(registry)
    }

    /// Atomically replaces the registry at the expected revision. Remount after success.
    pub fn compare_exchange_subject_registry(
        &self,
        expected: &crate::SubjectAuthorityRoot,
        registry: crate::SubjectRegistry,
    ) -> Result<crate::SubjectAuthorityRoot> {
        self.inner
            .compare_exchange_subject_registry(expected, registry)
    }

    pub fn open(config: StoreBackendConfig) -> Result<Self> {
        Ok(Self {
            inner: StorePlatform::open(config)?,
        })
    }

    pub fn open_in_memory(config: StoreBackendConfig) -> Result<Self> {
        Ok(Self {
            inner: StorePlatform::open_in_memory(config)?,
        })
    }

    pub fn open_with_firmware_resource_probe(
        config: StoreBackendConfig,
        probe: Arc<dyn RuntimeResourceProbe>,
    ) -> Result<Self> {
        #[cfg(not(feature = "target-esp"))]
        let inner = StorePlatform::open_with_firmware_resource_probe(config, Some(probe))?;
        #[cfg(feature = "target-esp")]
        let inner = StorePlatform::open_with_firmware_resource_probe(config, probe)?;
        Ok(Self { inner })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn open_for_nonproduction_harness(config: StoreBackendConfig) -> Result<Self> {
        Ok(Self {
            inner: StorePlatform::open(config)?,
        })
    }

    #[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
    pub fn from_nonproduction_store_platform(inner: StorePlatform) -> Self {
        Self { inner }
    }

    #[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
    pub fn prepare_for_nonproduction_harness(
        config: StoreBackendConfig,
    ) -> Result<NonproductionStorePreparation> {
        StorePlatform::prepare_for_nonproduction_harness(config)
            .map(|inner| NonproductionStorePreparation { inner })
    }

    pub fn config(&self) -> &StoreBackendConfig {
        self.inner.config()
    }

    /// Check the native database and governed records in a read-only transaction.
    /// This entry point also works when a damaged root prevents an ordinary mount.
    #[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
    pub fn verify_sqlite(config: &StoreBackendConfig) -> Result<SqliteVerificationReport> {
        StorePlatform::verify_sqlite_offline(config)
    }

    /// Offline compaction of a verified SQLite store. All SDK handles must
    /// be released and independent clients excluded by the host. This verifies
    /// the current file, drains WAL frames, and atomically replaces the main file.
    #[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
    pub fn compact_sqlite(config: &StoreBackendConfig) -> Result<crate::SqliteCompactionReport> {
        StorePlatform::compact_sqlite_offline(config)
    }

    /// Online compaction of an open SQLite store. Requires this handle to be the
    /// sole open in-process mount for the database path (clones of the same handle
    /// share one mount and are allowed; a second `open` or concurrent offline
    /// `verify_sqlite` on the same path fails closed). Cross-process exclusion
    /// remains the host's responsibility. Verifies the store atomically under the
    /// exclusive compaction lock, drains WAL frames and the read pool, replaces
    /// the main database file atomically, and restores connections.
    #[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
    pub fn compact_open_sqlite(&self) -> Result<crate::SqliteCompactionReport> {
        self.inner.compact_sqlite()
    }

    /// Rebuild proven derived data in one admitted transaction and reverify it.
    /// An unresolved finding leaves the original Store intact.
    #[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
    pub fn repair_sqlite(config: &StoreBackendConfig) -> Result<SqliteRepairOutcome> {
        StorePlatform::repair_sqlite_offline(config)
    }

    pub fn open_report(&self) -> &StoreOpenReport {
        self.inner.open_report()
    }

    /// Immutable 16-byte physical store instance identity for backends that persist one.
    pub fn physical_store_id(&self) -> Option<[u8; 16]> {
        self.open_report().physical_store_id()
    }

    /// Lowercase 32-character hex representation of [`Self::physical_store_id`].
    pub fn physical_store_id_hex(&self) -> Option<String> {
        self.open_report().physical_store_id_hex()
    }

    pub fn runtime_budget(&self) -> RuntimeBudgetReport {
        let authority = self.inner.runtime_budget_authority();
        RuntimeBudgetLease::active_report(&authority).unwrap_or_else(|| {
            self.inner
                .current_runtime_budget(crate::runtime_facade_types::current_resource_unix_secs())
        })
    }

    pub fn acquire_runtime_budget_lease(&self) -> Result<RuntimeBudgetLease> {
        RuntimeBudgetLease::issue(self.inner.runtime_budget_authority())
    }

    pub fn execute_with_runtime_budget_lease<T>(
        &self,
        lease: &RuntimeBudgetLease,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        lease.execute(&self.inner.runtime_budget_authority(), operation)
    }

    pub fn capacity(&self) -> StoreCapacityBudget {
        self.inner.capacity()
    }

    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn platform(&self) -> &StorePlatform {
        &self.inner
    }

    pub(crate) fn into_platform(self) -> StorePlatform {
        self.inner
    }

    #[cfg(all(test, not(feature = "target-esp")))]
    pub(crate) fn from_platform(inner: StorePlatform) -> Self {
        Self { inner }
    }

    #[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
    pub fn export_replay_snapshot(&self) -> Result<crate::storage::types::StoreSnapshot> {
        self.inner.export_store_snapshot()
    }

    #[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
    pub fn import_replay_snapshot(
        &self,
        snapshot: &crate::storage::types::StoreSnapshot,
    ) -> Result<()> {
        self.inner.import_store_snapshot(snapshot)
    }

    #[cfg(all(not(feature = "target-esp"), feature = "nonproduction-replay-harness"))]
    pub fn replay_harness(&self) -> ReplayStoreHarness<'_> {
        ReplayStoreHarness::new(&self.inner)
    }
}

pub(crate) struct RuntimeMetricEventAcquisition {
    pub events: Vec<MemoryStoreEvent>,
    pub evidence: RuntimeMetricEvidenceSummary,
}

pub(crate) fn acquire_runtime_metric_events(
    platform: &StorePlatform,
    external_sqlite_paths: &[PathBuf],
    runtime_budget: &RuntimeBudgetReport,
) -> Result<RuntimeMetricEventAcquisition> {
    runtime_budget
        .validate_for_admission(crate::runtime_facade_types::current_resource_unix_secs())?;
    let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
    validate_external_metric_store_root_count(
        external_sqlite_paths.len(),
        capacity.metric_source_max_items,
    )?;
    let mut accumulator = RuntimeMetricEventAccumulator::new(
        capacity.metric_source_max_items,
        capacity.event_log_max_items,
        capacity.snapshot_max_bytes,
    );
    let primary_capacity = accumulator.remaining_source_capacity(capacity)?;
    accumulator.admit_source(platform.read_metric_events(primary_capacity)?)?;

    if !external_sqlite_paths.is_empty() {
        let primary_root = platform
            .config()
            .data_path()
            .map(canonical_metric_root)
            .transpose()?;
        let mut admitted_roots = BTreeSet::new();
        for root in external_sqlite_paths {
            let canonical_root = canonical_metric_root(root)?;
            if primary_root.as_ref() == Some(&canonical_root)
                || !admitted_roots.insert(canonical_root.clone())
            {
                continue;
            }
            let source_capacity = accumulator.remaining_source_capacity(capacity)?;
            accumulator.admit_source(StorePlatform::read_sqlite_metric_events(
                &canonical_root,
                source_capacity,
            )?)?;
        }
    }
    accumulator.finish()
}

fn validate_external_metric_store_root_count(
    external_store_count: usize,
    max_source_stores: usize,
) -> Result<()> {
    if max_source_stores == 0 || external_store_count > max_source_stores.saturating_sub(1) {
        return Err(Error::config(
            "runtime_metrics_source_store_capacity",
            "runtime metric source stores exceed the active store evidence budget",
        ));
    }
    Ok(())
}

fn canonical_metric_root(root: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(root)
        .map_err(|error| Error::io("runtime_metrics_event_store_root", error))
}

struct RuntimeMetricEventAccumulator {
    max_source_stores: usize,
    max_input_events: usize,
    max_snapshot_bytes: usize,
    source_store_count: usize,
    input_event_count: usize,
    accounted_snapshot_bytes: usize,
    duplicate_event_count: usize,
    events_by_id: BTreeMap<String, MemoryStoreEvent>,
}

impl RuntimeMetricEventAccumulator {
    fn new(max_source_stores: usize, max_input_events: usize, max_snapshot_bytes: usize) -> Self {
        Self {
            max_source_stores,
            max_input_events,
            max_snapshot_bytes,
            source_store_count: 0,
            input_event_count: 0,
            accounted_snapshot_bytes: 0,
            duplicate_event_count: 0,
            events_by_id: BTreeMap::new(),
        }
    }

    fn remaining_source_capacity(&self, base: StoreCapacityBudget) -> Result<StoreCapacityBudget> {
        if self.source_store_count >= self.max_source_stores {
            return Err(Error::config(
                "runtime_metrics_source_store_capacity",
                "runtime metric source stores exceed the active store evidence budget",
            ));
        }
        Ok(StoreCapacityBudget {
            metric_source_max_items: self
                .max_source_stores
                .checked_sub(self.source_store_count)
                .ok_or_else(|| {
                    Error::config(
                        "runtime_metrics_source_store_capacity",
                        "runtime metric source budget underflow",
                    )
                })?,
            event_log_max_items: self
                .max_input_events
                .checked_sub(self.input_event_count)
                .ok_or_else(|| {
                    Error::config(
                        "runtime_metrics_event_capacity",
                        "runtime metric event budget underflow",
                    )
                })?,
            snapshot_max_bytes: self
                .max_snapshot_bytes
                .checked_sub(self.accounted_snapshot_bytes)
                .ok_or_else(|| {
                    Error::config(
                        "runtime_metrics_event_bytes",
                        "runtime metric byte budget underflow",
                    )
                })?,
            ..base
        })
    }

    fn admit_source(&mut self, read: StoreMetricEventSourceRead) -> Result<()> {
        let next_source_count = self.source_store_count.checked_add(1).ok_or_else(|| {
            Error::config(
                "runtime_metrics_source_store_capacity",
                "runtime metric source count overflow",
            )
        })?;
        let next_input_event_count = self
            .input_event_count
            .checked_add(read.events.len())
            .ok_or_else(|| {
                Error::config(
                    "runtime_metrics_event_capacity",
                    "runtime metric event count overflow",
                )
            })?;
        let next_snapshot_bytes = self
            .accounted_snapshot_bytes
            .checked_add(read.accounted_snapshot_bytes)
            .ok_or_else(|| {
                Error::config(
                    "runtime_metrics_event_bytes",
                    "runtime metric byte count overflow",
                )
            })?;
        if next_source_count > self.max_source_stores {
            return Err(Error::config(
                "runtime_metrics_source_store_capacity",
                "runtime metric source stores exceed the active store evidence budget",
            ));
        }
        if next_input_event_count > self.max_input_events {
            return Err(Error::config(
                "runtime_metrics_event_capacity",
                "runtime metric event acquisition exceeds the active store event budget",
            ));
        }
        if next_snapshot_bytes > self.max_snapshot_bytes {
            return Err(Error::config(
                "runtime_metrics_event_bytes",
                "runtime metric event acquisition exceeds the active store byte budget",
            ));
        }
        self.source_store_count = next_source_count;
        self.input_event_count = next_input_event_count;
        self.accounted_snapshot_bytes = next_snapshot_bytes;
        for event in read.events {
            event.validate_current_schema("runtime_metrics_event_schema")?;
            match self.events_by_id.get(&event.event_id) {
                Some(existing) if existing == &event => {
                    self.duplicate_event_count =
                        self.duplicate_event_count.checked_add(1).ok_or_else(|| {
                            Error::config(
                                "runtime_metrics_evidence",
                                "runtime metric duplicate count overflow",
                            )
                        })?;
                }
                Some(_) => {
                    return Err(Error::config(
                        "runtime_metric_event_identity_conflict",
                        "one runtime metric event id resolves to different event bytes",
                    ));
                }
                None => {
                    self.events_by_id.insert(event.event_id.clone(), event);
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<RuntimeMetricEventAcquisition> {
        let mut events = self.events_by_id.into_values().collect::<Vec<_>>();
        events.compact_sort_by(|left, right| {
            (left.timestamp_unix_secs, left.event_id.as_str())
                .cmp(&(right.timestamp_unix_secs, right.event_id.as_str()))
        });
        let admitted_unique_event_count = u64::try_from(events.len()).map_err(|_| {
            Error::config(
                "runtime_metrics_evidence",
                "runtime metric event count exceeds u64",
            )
        })?;
        let source_store_count = u64::try_from(self.source_store_count).map_err(|_| {
            Error::config(
                "runtime_metrics_evidence",
                "runtime metric source count exceeds u64",
            )
        })?;
        let input_event_count = u64::try_from(self.input_event_count).map_err(|_| {
            Error::config(
                "runtime_metrics_evidence",
                "runtime metric input event count exceeds u64",
            )
        })?;
        let duplicate_event_count = u64::try_from(self.duplicate_event_count).map_err(|_| {
            Error::config(
                "runtime_metrics_evidence",
                "runtime metric duplicate event count exceeds u64",
            )
        })?;
        Ok(RuntimeMetricEventAcquisition {
            events,
            evidence: RuntimeMetricEvidenceSummary {
                source_store_count,
                input_event_count,
                admitted_unique_event_count,
                duplicate_event_count,
            },
        })
    }
}

#[cfg(all(test, not(feature = "target-esp")))]
mod runtime_metric_event_acquisition_tests {
    use super::*;
    use crate::storage::types::{MemoryStoreEventKind, StoreEventScope};

    fn event(event_id: &str, timestamp: u64) -> MemoryStoreEvent {
        MemoryStoreEvent::new(
            event_id,
            MemoryStoreEventKind::RuntimeLifecycle,
            StoreEventScope::system("metrics"),
            timestamp,
        )
    }

    fn source_read(events: Vec<MemoryStoreEvent>) -> StoreMetricEventSourceRead {
        StoreMetricEventSourceRead {
            events,
            accounted_snapshot_bytes: 0,
        }
    }

    #[test]
    fn exact_duplicates_are_deduplicated_and_conflicts_fail_closed() {
        let original = event("same-id", 1);
        let mut accumulator = RuntimeMetricEventAccumulator::new(4, 4, usize::MAX);
        accumulator
            .admit_source(source_read(vec![original.clone()]))
            .expect("first source");
        accumulator
            .admit_source(source_read(vec![original.clone()]))
            .expect("exact duplicate");
        let report = accumulator.finish().expect("acquisition");
        assert_eq!(report.events, vec![original.clone()]);
        assert_eq!(report.evidence.source_store_count, 2);
        assert_eq!(report.evidence.input_event_count, 2);
        assert_eq!(report.evidence.admitted_unique_event_count, 1);
        assert_eq!(report.evidence.duplicate_event_count, 1);

        let mut conflict = RuntimeMetricEventAccumulator::new(4, 4, usize::MAX);
        conflict
            .admit_source(source_read(vec![original]))
            .expect("first source");
        let error = conflict
            .admit_source(source_read(vec![event("same-id", 2)]))
            .expect_err("identity conflict");
        assert_eq!(error.stage(), "runtime_metric_event_identity_conflict");
    }

    #[test]
    fn acquisition_order_is_deterministic_and_capacity_is_exact() {
        let mut forward = RuntimeMetricEventAccumulator::new(2, 2, usize::MAX);
        forward
            .admit_source(source_read(vec![event("z", 1), event("a", 1)]))
            .expect("exact capacity");
        let forward = forward.finish().expect("forward");

        let mut reverse = RuntimeMetricEventAccumulator::new(2, 2, usize::MAX);
        reverse
            .admit_source(source_read(vec![event("a", 1), event("z", 1)]))
            .expect("reverse");
        let reverse = reverse.finish().expect("reverse");
        assert_eq!(forward.events, reverse.events);

        let mut overflow = RuntimeMetricEventAccumulator::new(1, 1, usize::MAX);
        let error = overflow
            .admit_source(source_read(vec![event("a", 1), event("b", 2)]))
            .expect_err("N plus one");
        assert_eq!(error.stage(), "runtime_metrics_event_capacity");
    }

    #[test]
    fn source_store_capacity_is_exact_and_checked_before_path_access() {
        assert!(validate_external_metric_store_root_count(2, 3).is_ok());
        let error = validate_external_metric_store_root_count(3, 3)
            .expect_err("primary plus N external stores exceeds N");
        assert_eq!(error.stage(), "runtime_metrics_source_store_capacity");

        let mut accumulator = RuntimeMetricEventAccumulator::new(1, 4, usize::MAX);
        accumulator
            .admit_source(source_read(Vec::new()))
            .expect("exact source");
        let error = accumulator
            .admit_source(source_read(Vec::new()))
            .expect_err("empty sources cannot bypass source capacity");
        assert_eq!(error.stage(), "runtime_metrics_source_store_capacity");
    }

    #[cfg(feature = "sqlite-store")]
    mod sqlite_sources {
        use super::*;
        use crate::StoreBackendConfig;
        use rusqlite::Connection;

        fn metric_test_profile() -> crate::ProfileId {
            #[cfg(feature = "nonproduction-replay-harness")]
            return crate::ProfileId::native_dev_full().expect("native dev-full profile");
            #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "macos"))]
            return crate::ProfileId::DesktopMacosEmbeddedSdk;
            #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "windows"))]
            return crate::ProfileId::DesktopWindowsEmbeddedSdk;
            #[cfg(all(not(feature = "nonproduction-replay-harness"), target_os = "linux"))]
            return crate::ProfileId::DesktopLinuxEmbeddedSdk;
            #[cfg(all(
                not(feature = "nonproduction-replay-harness"),
                not(any(target_os = "macos", target_os = "windows", target_os = "linux"))
            ))]
            compile_error!("runtime metric store tests require a supported host target");
        }

        fn metric_store_root(label: &str) -> PathBuf {
            std::env::temp_dir().join(format!(
                "bm-runtime-metrics-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("system time")
                    .as_nanos()
            ))
        }

        fn runtime_budget(platform: &StorePlatform) -> RuntimeBudgetReport {
            platform
                .current_runtime_budget(crate::runtime_facade_types::current_resource_unix_secs())
        }

        fn write_metric_event_store(
            path: &Path,
            profile: crate::ProfileId,
            events: &[MemoryStoreEvent],
        ) {
            let config = StoreBackendConfig::sqlite(path, profile)
                .unwrap()
                .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
            drop(StorePlatform::open(config).unwrap());
            let mut connection = Connection::open(path).unwrap();
            let tx = connection.transaction().unwrap();
            tx.execute("DELETE FROM bm_events", []).unwrap();
            for event in events {
                insert_raw(&tx, &event.event_id, &serde_json::to_string(event).unwrap());
            }
            tx.commit().unwrap();
        }

        fn insert_raw(connection: &Connection, id: &str, raw: &str) {
            connection
                .execute(
                    "INSERT INTO bm_events(event_id, memory_space_id, subject_id, kind, payload_json) \
                     VALUES (?1, 'default', 'system', 'runtime_lifecycle', ?2)",
                    (id, raw),
                )
                .unwrap();
        }

        #[test]
        fn current_and_external_sqlite_sources_deduplicate_exact_event_bytes() {
            let profile = metric_test_profile();
            let platform = StorePlatform::open(
                StoreBackendConfig::in_memory(profile).expect("in-memory config"),
            )
            .expect("open platform");
            platform
                .append_event(event("primary-open", 1))
                .expect("seed primary event");
            let current = platform.read_events().expect("current events");
            assert_eq!(current.len(), 1);
            let external_root = metric_store_root("duplicate");
            write_metric_event_store(&external_root, profile, &current);

            let acquisition = acquire_runtime_metric_events(
                &platform,
                std::slice::from_ref(&external_root),
                &runtime_budget(&platform),
            )
            .expect("deduplicated acquisition");

            assert_eq!(acquisition.events, current);
            assert_eq!(acquisition.evidence.source_store_count, 2);
            assert_eq!(acquisition.evidence.input_event_count, 2);
            assert_eq!(acquisition.evidence.admitted_unique_event_count, 1);
            assert_eq!(acquisition.evidence.duplicate_event_count, 1);
            std::fs::remove_file(external_root).expect("remove event store");
        }

        #[test]
        fn aggregate_event_budget_rejects_before_parsing_an_excess_row() {
            let profile = metric_test_profile();
            let platform = StorePlatform::open(
                StoreBackendConfig::in_memory(profile).expect("in-memory config"),
            )
            .expect("open platform");
            let root = metric_store_root("aggregate-event-budget");
            write_metric_event_store(&root, profile, &[]);
            let budget = runtime_budget(&platform);
            let primary_event_count = platform.read_events().expect("primary events").len();
            let external_exact = budget
                .store_budget
                .event_log_max_items
                .checked_sub(primary_event_count)
                .expect("primary fits active event budget");
            let mut connection = Connection::open(&root).unwrap();
            let tx = connection.transaction().unwrap();
            for index in 0..external_exact {
                let id = format!("external-{index}");
                insert_raw(
                    &tx,
                    &id,
                    &serde_json::to_string(&event(&id, index as u64 + 1)).unwrap(),
                );
            }
            // The SQLite scope index accepts this JSON. Event decoding would
            // reject its shape if the acquisition crossed the aggregate limit.
            insert_raw(&tx, "excess", r#"{"missing_event_fields":true}"#);
            tx.commit().unwrap();
            drop(connection);

            let error = match acquire_runtime_metric_events(
                &platform,
                std::slice::from_ref(&root),
                &budget,
            ) {
                Ok(_) => panic!("the aggregate N+1 event must fail before JSON parsing"),
                Err(error) => error,
            };

            assert_eq!(error.stage(), "runtime_metrics_event_capacity");
            std::fs::remove_file(root).expect("remove event store");
        }

        #[test]
        fn aggregate_source_bytes_reject_from_metadata_before_event_parsing() {
            let profile = metric_test_profile();
            let platform = StorePlatform::open(
                StoreBackendConfig::in_memory(profile).expect("in-memory config"),
            )
            .expect("open platform");
            let root = metric_store_root("aggregate-byte-budget");
            write_metric_event_store(&root, profile, &[]);
            let budget = runtime_budget(&platform);
            let mut oversized = " ".repeat(budget.store_budget.snapshot_max_bytes);
            oversized.push_str("{}");
            insert_raw(&Connection::open(&root).unwrap(), "oversized", &oversized);
            let error = match acquire_runtime_metric_events(
                &platform,
                std::slice::from_ref(&root),
                &budget,
            ) {
                Ok(_) => {
                    panic!("source metadata must exceed the aggregate byte budget before parsing")
                }
                Err(error) => error,
            };

            assert_eq!(error.stage(), "runtime_metrics_event_bytes");
            std::fs::remove_file(root).expect("remove event store");
        }

        #[test]
        fn primary_and_external_source_with_one_event_id_and_different_bytes_fail_closed() {
            let profile = metric_test_profile();
            let platform = StorePlatform::open(
                StoreBackendConfig::in_memory(profile).expect("in-memory config"),
            )
            .expect("open platform");
            platform
                .append_event(event("primary-conflict", 1))
                .expect("seed primary event");
            let root = metric_store_root("conflict");
            let mut conflicting = platform.read_events().expect("primary events")[0].clone();
            conflicting.timestamp_unix_secs = conflicting.timestamp_unix_secs.saturating_add(1);
            write_metric_event_store(&root, profile, &[conflicting]);

            let error = match acquire_runtime_metric_events(
                &platform,
                std::slice::from_ref(&root),
                &runtime_budget(&platform),
            ) {
                Ok(_) => panic!("event identity conflict must fail closed"),
                Err(error) => error,
            };

            assert_eq!(error.stage(), "runtime_metric_event_identity_conflict");
            std::fs::remove_file(root).expect("remove event store");
        }

        #[test]
        fn external_metrics_reject_wal_without_creating_sidecars() {
            let path = metric_store_root("foreign-wal");
            {
                let db = Connection::open(&path).unwrap();
                db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE unrelated(id INTEGER);")
                    .unwrap();
            }
            let sidecar = |suffix: &str| {
                let mut os = path.as_os_str().to_owned();
                os.push(suffix);
                PathBuf::from(os)
            };
            let before = std::fs::read(&path).unwrap();
            assert!(!sidecar("-shm").exists() && !sidecar("-wal").exists());
            assert!(
                StorePlatform::read_sqlite_metric_events(&path, StoreCapacityBudget::full())
                    .is_err()
            );
            assert!(!sidecar("-shm").exists() && !sidecar("-wal").exists());
            assert_eq!(std::fs::read(&path).unwrap(), before);
            std::fs::remove_file(path).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn external_metrics_read_directory_alias_and_reject_database_symlink() {
            let root = metric_store_root("directory-alias");
            let real = root.join("real");
            let alias = root.join("alias");
            std::fs::create_dir_all(&real).unwrap();
            std::os::unix::fs::symlink(&real, &alias).unwrap();
            let source = real.join("events.sqlite");
            let event = event("directory-alias", 1);
            write_metric_event_store(&source, metric_test_profile(), std::slice::from_ref(&event));
            let capacity = StoreCapacityBudget::full();
            let read =
                StorePlatform::read_sqlite_metric_events(&alias.join("events.sqlite"), capacity)
                    .expect("the verified database is reachable through a directory alias");
            assert_eq!(read.events, [event]);

            let linked_file = root.join("linked.sqlite");
            std::os::unix::fs::symlink(&source, &linked_file).unwrap();
            let error = StorePlatform::read_sqlite_metric_events(&linked_file, capacity)
                .err()
                .expect("a symbolic link in place of the database must be refused");
            assert_eq!(error.stage(), "sqlite_store_open_preflight");
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn sqlite_event_source_rejects_corrupt_old_event_and_old_manifest_shapes() {
            let profile = metric_test_profile();
            let capacity = crate::StoreCapacityBudget::full();

            let corrupt_root = metric_store_root("corrupt");
            let original = event("corrupt", 1);
            let marker = serde_json::to_string(&original).unwrap();
            write_metric_event_store(&corrupt_root, profile, std::slice::from_ref(&original));
            assert_eq!(
                StorePlatform::read_sqlite_metric_events(&corrupt_root, capacity)
                    .unwrap()
                    .events,
                [original]
            );
            // Malformed JSON cannot be inserted through the current scope
            // expression index. Corrupt one byte of a committed fixture row.
            let mut image = std::fs::read(&corrupt_root).unwrap();
            let mut matches = image
                .windows(marker.len())
                .enumerate()
                .filter(|(_, bytes)| *bytes == marker.as_bytes());
            let offset = matches.next().expect("committed event payload").0;
            assert!(matches.next().is_none());
            image[offset] = b'!';
            std::fs::write(&corrupt_root, image).unwrap();
            let invalid = StorePlatform::read_sqlite_metric_events(&corrupt_root, capacity)
                .err()
                .expect("corrupt JSON must fail closed at acquisition");
            assert!(matches!(
                invalid,
                Error::Config {
                    stage: "runtime_metrics_event_store",
                    ..
                }
            ));

            let old_event_root = metric_store_root("old-event");
            let mut old_event = serde_json::to_value(event("old-event", 1)).expect("event value");
            old_event["schema_version"] = serde_json::json!(0);
            write_metric_event_store(&old_event_root, profile, &[]);
            insert_raw(
                &Connection::open(&old_event_root).unwrap(),
                "old-event",
                &old_event.to_string(),
            );
            let error = StorePlatform::read_sqlite_metric_events(&old_event_root, capacity)
                .err()
                .expect("old event schema must fail closed");
            assert_eq!(error.stage(), "runtime_metrics_event_store");
            assert!(error
                .to_string()
                .contains("unsupported event schema version 0"));

            let old_manifest_root = metric_store_root("old-manifest");
            write_metric_event_store(&old_manifest_root, profile, &[]);
            Connection::open(&old_manifest_root)
                .unwrap()
                .execute("UPDATE bm_meta SET schema_version = 0 WHERE id = 1", [])
                .unwrap();
            let error = StorePlatform::read_sqlite_metric_events(&old_manifest_root, capacity)
                .err()
                .expect("old manifest schema must fail closed");
            assert_eq!(error.stage(), "runtime_metrics_event_store");
            assert!(error.to_string().contains("unsupported SQLite schema"));

            for root in [corrupt_root, old_event_root, old_manifest_root] {
                std::fs::remove_file(root).expect("remove event store");
            }
        }
    }
}
