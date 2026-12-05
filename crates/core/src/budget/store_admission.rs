use super::{RuntimeBudgetAuthority, RuntimeBudgetReadmissionRequired, RuntimeStoreMedium};
use crate::resource::{RuntimeResourceSnapshot, RuntimeResourceUnavailableReason};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug)]
pub(super) enum VolatileSampleClock {
    OtherMedium,
    LiveProbe,
    CachedProbe { origin: Instant },
}

impl VolatileSampleClock {
    pub(super) fn new(
        medium: RuntimeStoreMedium,
        probe: &crate::resource::RuntimeResourceProbeRegistration,
    ) -> Self {
        if medium != RuntimeStoreMedium::VolatileMemory {
            Self::OtherMedium
        } else if probe.samples_volatile_memory_during_probe() {
            Self::LiveProbe
        } else {
            Self::CachedProbe {
                origin: Instant::now(),
            }
        }
    }

    pub(super) fn mark(&self) -> Option<Instant> {
        match self {
            Self::OtherMedium => None,
            Self::LiveProbe => Some(Instant::now()),
            Self::CachedProbe { origin } => Some(*origin),
        }
    }
}

/// 持久文件系统在采样时的余量，首批供 SQLite 使用。写事务还需扣除采样后的增长。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesystemHeadroom {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub reserve_bytes: u64,
    pub writable_growth_bytes: u64,
}

impl FilesystemHeadroom {
    pub(super) fn from_snapshot(
        medium: RuntimeStoreMedium,
        snapshot: &RuntimeResourceSnapshot,
    ) -> Option<Self> {
        if medium != RuntimeStoreMedium::PersistentFilesystem
            || snapshot.stale
            || !matches!(
                snapshot.unavailable_reason,
                None | Some(RuntimeResourceUnavailableReason::MemoryUnavailable)
            )
        {
            return None;
        }
        Self::from_volume_bytes(
            snapshot.storage_total_bytes?,
            snapshot.storage_available_bytes?,
        )
    }

    /// Apply the filesystem reserve to an observation of the actual target volume.
    pub fn from_volume_bytes(total_bytes: u64, available_bytes: u64) -> Option<Self> {
        if total_bytes == 0 || available_bytes > total_bytes {
            return None;
        }
        let reserve_bytes = (8 * 1024 * 1024).max(total_bytes.div_ceil(100));
        Some(Self {
            total_bytes,
            available_bytes,
            reserve_bytes,
            writable_growth_bytes: available_bytes.saturating_sub(reserve_bytes),
        })
    }
}

impl RuntimeBudgetAuthority {
    /// Earliest trusted start of this observation in the Store's monotonic time
    /// domain. Providers of cached observations keep the initial Store window.
    pub fn volatile_sample_started_at(&self, report_id: &str) -> Option<std::time::Instant> {
        let state = self.state.read().unwrap_or_else(|error| error.into_inner());
        (state.report.report_id == report_id
            && state.report.store_medium == RuntimeStoreMedium::VolatileMemory)
            .then_some(state.sample_started_at)
            .flatten()
    }

    /// 在 Store 写锁内复核已验真的报告，读取缓存即可，无需触发探针或重算摘要。
    pub fn validate_cached_admission(&self, report_id: &str, now_secs: u64) -> Result<()> {
        let state = self.state.read().unwrap_or_else(|error| error.into_inner());
        let reason = if state.resource_cache.requires_refresh(now_secs) {
            RuntimeBudgetReadmissionRequired::StaleOrExpired
        } else if state.report.report_id != report_id {
            RuntimeBudgetReadmissionRequired::Superseded
        } else {
            return Ok(());
        };
        Err(Error::Other {
            stage: "runtime_budget_admission",
            source: Box::new(reason),
        })
    }
}
