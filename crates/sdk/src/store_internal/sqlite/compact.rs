//! Verified, offline maintenance. A result concerns only the newly installed
//! main file, never old media, backups, or independent SQLite clients.
use super::*;
use maintenance::Lease;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteCompactionReport {
    pub pages_before: u64,
    pub pages_after: u64,
    pub freelist_before: u64,
    pub freelist_after: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    /// Physical payload rows removed, excluding counter updates and retirement tickets.
    pub reclaimed_archive_rows: u64,
    pub candidate_peak_allocated_bytes: u64,
    pub duration_ms: u64,
    pub verified: bool,
}

/// Reclamation commits independently of publishing the compacted image.
/// Keep the original failure available in the standard error chain.
#[derive(Debug)]
struct ReclamationProgress {
    rows: u64,
    failure: Error,
}

impl std::fmt::Display for ReclamationProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "reclaimed_archive_rows={} ({})", self.rows, self.failure)
    }
}

impl std::error::Error for ReclamationProgress {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.failure)
    }
}

impl SqliteCompactionReport {
    /// Number of confirmed, committed payload deletions before a failed
    /// `compact_sqlite` call returned its error.
    pub fn reclaimed_before_error(error: &Error) -> u64 {
        std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<ReclamationProgress>())
            .map_or(0, |progress| progress.rows)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use local::{recover, run};

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn run(
    _: &StoreBackendConfig,
    _: &StoreOpenPreflight,
    _: StoreAdmissionAuthority,
    _: StoreTransactionAdmission,
    _: u64,
) -> Result<SqliteCompactionReport> {
    Err(Error::config_code(
        maintenance::STAGE,
        "atomic_file_publication_unavailable",
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn recover(
    lease: &Lease,
    _: &Path,
    _: &StoreBackendConfig,
    _: &StoreOpenPreflight,
) -> Result<()> {
    if lease.pending()? {
        return Err(Error::config_code(
            maintenance::STAGE,
            "pending_sqlite_maintenance",
        ));
    }
    Ok(())
}

#[cfg(all(
    test,
    feature = "nonproduction-replay-harness",
    any(target_os = "macos", target_os = "linux")
))]
mod tests;
