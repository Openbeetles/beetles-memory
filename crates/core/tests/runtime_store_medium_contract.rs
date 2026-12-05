use bm_core::budget::{
    compile_runtime_budget, RuntimeBudgetInput, RuntimeBudgetReport, RuntimeStoreMedium,
    StaticPlatformManifest,
};
use bm_core::feature_gate::ProfileId;
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{
    RuntimeResourceProbeSource, RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
};

const GIB: u64 = 1024 * 1024 * 1024;

#[test]
fn volatile_growth_uses_available_ram_and_working_set_is_independent_of_disk() {
    let ample = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 128 * GIB);
    let full_disk = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 1);
    assert_eq!(ample.store_working_set, full_disk.store_working_set);
    let ram = ample.volatile_memory_headroom.expect("volatile RAM sample");
    assert_eq!(ram.available_bytes, 8 * GIB);
    assert_eq!(
        ram.additional_bytes,
        ram.available_bytes - ram.reserve_bytes
    );
    assert!(ample.store_working_set.max_staging_bytes > 0);
    assert!(ample.embedded_write_headroom.is_none());
    let file = compile_host_store(RuntimeStoreMedium::PersistentFilesystem, 8 * GIB, 1);
    assert_eq!(file.store_working_set, ample.store_working_set);
    assert!(file.volatile_memory_headroom.is_none());
}

#[test]
fn embedded_write_requires_flash_heap_and_a_contiguous_internal_block() {
    let profile = ProfileId::EspEmbeddedSdk;
    let mut snapshot = host_snapshot(0, 0);
    snapshot.source = RuntimeResourceProbeSource::FirmwareManifest;
    snapshot.memory_total_bytes = None;
    snapshot.memory_available_bytes = None;
    snapshot.storage_total_bytes = Some(4 * 1024 * 1024);
    snapshot.storage_available_bytes = Some(256 * 1024);
    snapshot.internal_heap_free_bytes = Some(96 * 1024);
    snapshot.internal_heap_largest_block_bytes = Some(12 * 1024);
    let compile = |snapshot| {
        compile_runtime_budget(RuntimeBudgetInput {
            profile,
            resource_snapshot: snapshot,
            static_platform_manifest: StaticPlatformManifest::for_profile(
                profile,
                RuntimeStoreMedium::EmbeddedFlash,
            ),
            provider_model_context_limit: None,
        })
    };
    let headroom = compile(snapshot.clone()).embedded_write_headroom.unwrap();
    assert!(headroom.admits(1024, 16 * 1024, 8 * 1024));
    assert!(!headroom.admits(headroom.flash_growth_bytes + 1, 1, 1));
    assert!(!headroom.admits(1, headroom.internal_heap_bytes + 1, 1));
    assert!(!headroom.admits(1, 16 * 1024, 13 * 1024));
    snapshot.internal_heap_largest_block_bytes = None;
    assert!(compile(snapshot).embedded_write_headroom.is_none());
}

#[test]
fn incomplete_native_ram_facts_do_not_authorize_growth_or_change_soul_quotas() {
    for (profile, source) in [
        (
            ProfileId::DesktopMacosEmbeddedSdk,
            RuntimeResourceProbeSource::HostMacos,
        ),
        (
            ProfileId::DesktopLinuxEmbeddedSdk,
            RuntimeResourceProbeSource::HostLinux,
        ),
        (
            ProfileId::DesktopWindowsEmbeddedSdk,
            RuntimeResourceProbeSource::HostWindows,
        ),
    ] {
        let mut snapshot = host_snapshot(8 * GIB, 32 * GIB);
        snapshot.source = source;
        let compile = |medium, snapshot| {
            compile_runtime_budget(RuntimeBudgetInput {
                profile,
                resource_snapshot: snapshot,
                static_platform_manifest: StaticPlatformManifest::for_profile(profile, medium),
                provider_model_context_limit: None,
            })
        };
        let volatile = compile(RuntimeStoreMedium::VolatileMemory, snapshot.clone());
        assert!(volatile.volatile_memory_headroom.is_some());
        snapshot.storage_available_bytes = Some(0);
        let full = compile(RuntimeStoreMedium::PersistentFilesystem, snapshot.clone());
        assert_eq!(volatile.governed_state_budget, full.governed_state_budget);
        assert_eq!(
            volatile.retention_quota_report().private_garden_quota,
            full.retention_quota_report().private_garden_quota
        );
        assert_eq!(
            volatile.retention_quota_report().procedural_quota,
            full.retention_quota_report().procedural_quota
        );
        for (total, available) in [
            (None, None),
            (Some(GIB), None),
            (None, Some(GIB)),
            (Some(0), Some(0)),
            (Some(1), Some(2)),
        ] {
            snapshot.memory_total_bytes = total;
            snapshot.memory_available_bytes = available;
            assert!(
                compile(RuntimeStoreMedium::VolatileMemory, snapshot.clone())
                    .volatile_memory_headroom
                    .is_none()
            );
        }
    }
}

fn host_snapshot(
    memory_available_bytes: u64,
    storage_available_bytes: u64,
) -> RuntimeResourceSnapshot {
    let mut snapshot = RuntimeResourceSnapshot::unavailable(
        10,
        RuntimeResourceProbeSource::StaticManifest,
        RuntimeResourceUnavailableReason::ProbeNotConfigured,
    );
    snapshot.pressure = PressureLevel::Normal;
    snapshot.memory_total_bytes = Some(memory_available_bytes.saturating_mul(2));
    snapshot.memory_available_bytes = Some(memory_available_bytes);
    snapshot.storage_total_bytes = Some(storage_available_bytes.saturating_mul(2));
    snapshot.storage_available_bytes = Some(storage_available_bytes);
    snapshot.unavailable_reason = None;
    snapshot
}

fn compile_host_store(
    medium: RuntimeStoreMedium,
    memory_available_bytes: u64,
    storage_available_bytes: u64,
) -> RuntimeBudgetReport {
    let profile = ProfileId::DesktopMacosStandaloneMemory;
    compile_runtime_budget(RuntimeBudgetInput {
        profile,
        resource_snapshot: host_snapshot(memory_available_bytes, storage_available_bytes),
        static_platform_manifest: StaticPlatformManifest::for_profile(profile, medium),
        provider_model_context_limit: None,
    })
}

#[test]
fn volatile_memory_store_budget_ignores_filesystem_capacity() {
    let constrained_disk = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 1);
    let abundant_disk = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 128 * GIB);

    assert_eq!(constrained_disk.store_budget, abundant_disk.store_budget);
}

#[test]
fn persistent_filesystem_store_budget_tracks_observed_storage() {
    let constrained_disk = compile_host_store(RuntimeStoreMedium::PersistentFilesystem, 8 * GIB, 1);
    let abundant_disk =
        compile_host_store(RuntimeStoreMedium::PersistentFilesystem, 8 * GIB, 128 * GIB);

    assert_ne!(constrained_disk.store_budget, abundant_disk.store_budget);
}

#[test]
fn embedded_flash_store_budget_tracks_memory_working_set_and_storage() {
    let profile = ProfileId::EspStandaloneMemory;
    const MIB: u64 = 1024 * 1024;
    let compile = |internal_free: u64, storage_available_bytes: u64| {
        let mut snapshot = RuntimeResourceSnapshot::unavailable(
            10,
            RuntimeResourceProbeSource::FirmwareManifest,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        snapshot.pressure = PressureLevel::Normal;
        snapshot.internal_heap_free_bytes = Some(internal_free);
        snapshot.internal_heap_minimum_free_bytes = Some(internal_free);
        snapshot.internal_heap_largest_block_bytes = Some(internal_free);
        // 有 PSRAM 的基线使 Flash 紧张时能单独成为决定预算的因素。
        snapshot.psram_total_bytes = Some(16 * MIB);
        snapshot.psram_free_bytes = Some(12 * MIB);
        snapshot.psram_largest_block_bytes = Some(8 * MIB);
        snapshot.storage_total_bytes = Some(32 * MIB);
        snapshot.storage_available_bytes = Some(storage_available_bytes);
        snapshot.unavailable_reason = None;
        compile_runtime_budget(RuntimeBudgetInput {
            profile,
            resource_snapshot: snapshot,
            static_platform_manifest: StaticPlatformManifest::for_profile(
                profile,
                RuntimeStoreMedium::EmbeddedFlash,
            ),
            provider_model_context_limit: None,
        })
    };

    let constrained_memory = compile(64 * 1024, 24 * MIB);
    let constrained_storage = compile(256 * 1024, MIB);
    let abundant = compile(256 * 1024, 24 * MIB);

    assert_ne!(constrained_memory.store_budget, abundant.store_budget);
    assert_ne!(constrained_storage.store_budget, abundant.store_budget);
}

#[test]
fn report_identity_includes_store_medium() {
    let volatile = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 128 * GIB);
    let persistent =
        compile_host_store(RuntimeStoreMedium::PersistentFilesystem, 8 * GIB, 128 * GIB);

    assert_eq!(volatile.store_medium, RuntimeStoreMedium::VolatileMemory);
    assert_eq!(
        volatile.static_platform_manifest.store_medium,
        RuntimeStoreMedium::VolatileMemory
    );
    assert_eq!(
        persistent.store_medium,
        RuntimeStoreMedium::PersistentFilesystem
    );
    assert_ne!(volatile.report_id, persistent.report_id);
}

#[test]
fn machine_resource_snapshot_does_not_claim_runtime_activity_or_health() {
    let report = compile_host_store(RuntimeStoreMedium::VolatileMemory, 8 * GIB, 128 * GIB);
    let value = serde_json::to_value(&report.resource_snapshot)
        .expect("serialize runtime resource snapshot");

    for forbidden in [
        "activeHttpCount",
        "activeWssCount",
        "activeRuntimeJobs",
        "inboundQueueDepth",
        "outboundQueueDepth",
        "tlsFragmentationRisk",
        "storageContentionRisk",
    ] {
        assert!(
            value.get(forbidden).is_none(),
            "machine snapshot must not own {forbidden}"
        );
    }
}

#[test]
fn production_budget_surface_has_no_static_runtime_report_constructor() {
    let source = include_str!("../src/budget.rs");

    assert!(source.contains("runtime-budget-public-surface: authority-only-report"));
    assert!(!source.contains("pub fn static_for_profile"));
}
