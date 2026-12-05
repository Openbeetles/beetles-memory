use super::{RuntimeStoreMedium, StaticPlatformManifest};
use crate::resource::{RuntimeResourceSnapshot, RuntimeResourceUnavailableReason};
use serde::{Deserialize, Serialize};

const KIB: u64 = 1024;

/// Peak temporary memory allowed for one Store operation. Persistent volume size
/// and the number of records already committed do not contribute to this limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreWorkingSetBudget {
    pub max_staging_bytes: u64,
    pub max_transaction_addresses: usize,
    pub max_transaction_events: usize,
}

impl StoreWorkingSetBudget {
    pub(super) const fn new(
        max_staging_bytes: u64,
        max_transaction_addresses: usize,
        max_transaction_events: usize,
    ) -> Self {
        Self {
            max_staging_bytes,
            max_transaction_addresses,
            max_transaction_events,
        }
    }

    pub(super) fn scaled(self, memory_percent: u32) -> Self {
        Self {
            max_staging_bytes: self.max_staging_bytes * u64::from(memory_percent) / 100,
            max_transaction_addresses: super::profile_ceilings::scale_usize(
                self.max_transaction_addresses,
                memory_percent,
            )
            .max(super::EVIDENCE_DOCUMENT_KV_ENTRY_ENVELOPE_PER_DOCUMENT),
            max_transaction_events: super::profile_ceilings::scale_usize(
                self.max_transaction_events,
                memory_percent,
            )
            .max(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolatileMemoryHeadroom {
    pub available_bytes: u64,
    pub reserve_bytes: u64,
    pub additional_bytes: u64,
}

impl VolatileMemoryHeadroom {
    pub(super) fn from_snapshot(
        manifest: &StaticPlatformManifest,
        sample: &RuntimeResourceSnapshot,
    ) -> Option<Self> {
        if manifest.store_medium != RuntimeStoreMedium::VolatileMemory
            || sample.stale
            || !matches!(
                sample.unavailable_reason,
                None | Some(RuntimeResourceUnavailableReason::StorageUnavailable)
            )
        {
            return None;
        }
        if manifest.deployment_target == crate::feature_gate::TargetFeature::Esp {
            // Host-side ESP emulation can use the volatile backend. Only the
            // attested internal heap is suitable for allocations of unknown class.
            let heap = sample.internal_heap_free_bytes?;
            let largest = sample.internal_heap_largest_block_bytes?;
            if largest > heap {
                return None;
            }
            let reserve_bytes = 8 * KIB;
            return Some(Self {
                available_bytes: heap,
                reserve_bytes,
                additional_bytes: heap.saturating_sub(reserve_bytes).min(largest),
            });
        }
        let total = sample.memory_total_bytes?;
        let available_bytes = sample.memory_available_bytes?;
        if total == 0 || available_bytes > total {
            return None;
        }
        // Preserve a host working margin even on a small device. Scale the
        // profile floor down on a host with less physical memory than its floor.
        let reserve_bytes = manifest
            .memory_floor_bytes
            .min(total / 8)
            .max(total.div_ceil(100));
        Some(Self {
            available_bytes,
            reserve_bytes,
            additional_bytes: available_bytes.saturating_sub(reserve_bytes),
        })
    }
}

/// Firmware figures are separate resources. A flash write cannot use free
/// PSRAM in place of a contiguous internal allocation required by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedWriteHeadroom {
    pub flash_growth_bytes: u64,
    pub internal_heap_bytes: u64,
    pub largest_internal_block_bytes: u64,
}

impl EmbeddedWriteHeadroom {
    pub fn flash_reserve(total_bytes: u64) -> u64 {
        (64 * KIB).max(total_bytes.div_ceil(100))
    }

    pub(super) fn from_snapshot(
        medium: RuntimeStoreMedium,
        sample: &RuntimeResourceSnapshot,
    ) -> Option<Self> {
        if medium != RuntimeStoreMedium::EmbeddedFlash
            || sample.stale
            || sample.unavailable_reason.is_some()
        {
            return None;
        }
        let total = sample.storage_total_bytes?;
        let available = sample.storage_available_bytes?;
        let heap = sample.internal_heap_free_bytes?;
        let largest = sample.internal_heap_largest_block_bytes?;
        if total == 0 || available > total || largest > heap {
            return None;
        }
        let internal_heap_bytes = heap.saturating_sub(8 * KIB);
        Some(Self {
            flash_growth_bytes: available.saturating_sub(Self::flash_reserve(total)),
            internal_heap_bytes,
            largest_internal_block_bytes: largest.min(internal_heap_bytes),
        })
    }

    pub fn admits(
        self,
        extra_flash_bytes: u64,
        peak_internal_heap_bytes: u64,
        largest_allocation_bytes: u64,
    ) -> bool {
        extra_flash_bytes <= self.flash_growth_bytes
            && peak_internal_heap_bytes <= self.internal_heap_bytes
            && largest_allocation_bytes <= peak_internal_heap_bytes
            && largest_allocation_bytes <= self.largest_internal_block_bytes
    }
}
