use super::*;
use crate::resource::{RuntimeResourceObservation, RuntimeResourceUnavailableReason};

fn compiler_fixture(profile: ProfileId) -> RuntimeBudgetInput {
    let store_medium = if profile.target() == TargetFeature::Esp {
        RuntimeStoreMedium::EmbeddedFlash
    } else {
        RuntimeStoreMedium::VolatileMemory
    };
    RuntimeBudgetInput {
        profile,
        resource_snapshot: RuntimeResourceSnapshot::unavailable(
            10,
            RuntimeResourceProbeSource::StaticManifest,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        ),
        static_platform_manifest: StaticPlatformManifest::for_profile(profile, store_medium),
        provider_model_context_limit: None,
    }
}

fn full_resource_compiler_fixture(profile: ProfileId) -> RuntimeBudgetInput {
    let store_medium = if profile.target() == TargetFeature::Esp {
        RuntimeStoreMedium::EmbeddedFlash
    } else {
        RuntimeStoreMedium::VolatileMemory
    };
    let manifest = StaticPlatformManifest::for_profile(profile, store_medium);
    let observation = RuntimeResourceObservation {
        observed_at_unix_secs: 10,
        ttl_ms: 30_000,
        stale: false,
        pressure: PressureLevel::Normal,
        available_parallelism: Some(16),
        memory_total_bytes: Some(manifest.memory_floor_bytes.saturating_mul(4)),
        memory_available_bytes: Some(manifest.memory_floor_bytes.saturating_mul(3)),
        internal_heap_free_bytes: None,
        internal_heap_minimum_free_bytes: None,
        internal_heap_largest_block_bytes: None,
        psram_total_bytes: None,
        psram_free_bytes: None,
        psram_largest_block_bytes: None,
        storage_total_bytes: Some(manifest.storage_floor_bytes.saturating_mul(4)),
        storage_available_bytes: Some(manifest.storage_floor_bytes.saturating_mul(3)),
        unavailable_reason: None,
        unavailable_detail: None,
    };
    RuntimeBudgetInput {
        profile,
        resource_snapshot: RuntimeResourceSnapshot::from_observation(
            RuntimeResourceProbeSource::StaticManifest,
            observation,
        ),
        static_platform_manifest: manifest,
        provider_model_context_limit: None,
    }
}

#[test]
fn provider_limit_only_caps_render_budget() {
    let mut input = compiler_fixture(ProfileId::ServerLinuxMemoryGateway);
    input.provider_model_context_limit = Some(ProviderModelContextLimit {
        provider: Some("local".to_string()),
        model: Some("qwen".to_string()),
        max_context_tokens: None,
        max_prompt_chars: Some(2048),
    });
    let report = compile_runtime_budget(input);
    assert_eq!(report.projection_render_budget.system_block_max_chars, 2048);
    assert!(report.projection_source_budget.context_assembly_max_chars > 2048);
    assert!(report
        .limited_by
        .contains(&"provider_model_context_limit".to_string()));
}

#[test]
fn report_identity_covers_compiler_metadata_and_complete_payload() {
    let report = compile_runtime_budget(compiler_fixture(ProfileId::ServerLinuxDevFull));
    let mut changed = report.clone();
    changed.report_id = "forged".to_string();
    changed
        .unavailable_reasons
        .push("synthetic_unavailable_reason".to_string());
    let changed = finalize_runtime_budget_report_id(changed);

    assert!(report.report_id.starts_with("rtb-v2-"));
    assert!(changed.report_id.starts_with("rtb-v2-"));
    assert_ne!(report.report_id, changed.report_id);
}

#[test]
fn admission_rejects_stale_expired_and_payload_tampered_reports() {
    let report = compile_runtime_budget(compiler_fixture(ProfileId::ServerLinuxDevFull));
    assert!(report.validate_for_admission(10).is_ok());

    let mut stale = report.clone();
    stale.resource_snapshot = stale.resource_snapshot.mark_stale();
    let stale = finalize_runtime_budget_report_id(stale);
    for error in [
        stale.validate_for_admission(10).unwrap_err(),
        report.validate_for_admission(40).unwrap_err(),
    ] {
        let Error::Other { source, .. } = error else {
            panic!("valid admission expiry needs a typed readmission reason");
        };
        assert_eq!(
            source.downcast_ref::<RuntimeBudgetReadmissionRequired>(),
            Some(&RuntimeBudgetReadmissionRequired::StaleOrExpired)
        );
    }
    assert_eq!(
        stale
            .validate_for_admission(10)
            .expect_err("stale report must not admit work")
            .stage(),
        "runtime_budget_admission"
    );

    assert_eq!(
        report
            .validate_for_admission(40)
            .expect_err("expired report must not admit work")
            .stage(),
        "runtime_budget_admission"
    );

    let mut tampered = report;
    tampered.store_budget.kv_max_entries = tampered.store_budget.kv_max_entries.saturating_add(1);
    assert!(tampered
        .validate_for_admission(10)
        .expect_err("report identity must cover admission capacity")
        .to_string()
        .contains("identity does not cover its payload"));
    assert!(tampered
        .validate_for_admission(40)
        .expect_err("expiry cannot disguise payload tampering")
        .to_string()
        .contains("identity does not cover its payload"));
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn nonproduction_store_ceiling_clamps_each_field_and_recompiles_derivatives() {
    let input = compiler_fixture(ProfileId::ServerLinuxDevFull);
    let compiled = compile_runtime_budget(input.clone()).store_budget;
    let mut requested = compiled;
    requested.event_log_max_items = 2;
    requested.logical_namespace_max_bytes = compiled.logical_namespace_max_bytes + 32;
    let limits = NonproductionRuntimeBudgetLimits::new()
        .try_with_store_budget_limit(requested)
        .unwrap();

    let report = compile_nonproduction_runtime_budget(input, limits).unwrap();

    assert_eq!(report.store_budget.event_log_max_items, 2);
    assert_eq!(
        report.store_budget.logical_namespace_max_bytes,
        compiled.logical_namespace_max_bytes
    );
    assert_eq!(report.store_budget.kv_max_entries, compiled.kv_max_entries);
    assert_eq!(
        report
            .evidence_document_budget
            .max_documents_per_transaction,
        2
    );
}

#[test]
fn eleven_profiles_have_distinct_budget_reports() {
    let profiles = [
        ProfileId::EspStandaloneMemory,
        ProfileId::EspEmbeddedSdk,
        ProfileId::LinuxDeviceStandaloneMemory,
        ProfileId::LinuxDeviceEmbeddedSdk,
        ProfileId::DesktopMacosStandaloneMemory,
        ProfileId::DesktopMacosEmbeddedSdk,
        ProfileId::DesktopMacosDevFull,
        ProfileId::DesktopLinuxEmbeddedSdk,
        ProfileId::DesktopWindowsEmbeddedSdk,
        ProfileId::DesktopWindowsDevFull,
        ProfileId::ServerLinuxMemoryGateway,
        ProfileId::ServerLinuxDevFull,
    ];
    let mut render_budgets = Vec::new();
    for profile in profiles {
        render_budgets.push(
            compile_runtime_budget(compiler_fixture(profile))
                .projection_render_budget
                .system_block_max_chars,
        );
    }
    render_budgets.compact_sort();
    render_budgets.dedup();
    assert!(render_budgets.len() >= 6);
}

#[test]
fn desktop_embedded_sdks_share_an_exact_8192_event_ceiling() {
    for profile in [
        ProfileId::DesktopMacosEmbeddedSdk,
        ProfileId::DesktopLinuxEmbeddedSdk,
        ProfileId::DesktopWindowsEmbeddedSdk,
    ] {
        let report = compile_runtime_budget(full_resource_compiler_fixture(profile));
        assert_eq!(report.store_budget.event_log_max_items, 8192, "{profile:?}");
    }

    let esp = compile_runtime_budget(full_resource_compiler_fixture(ProfileId::EspEmbeddedSdk));
    assert_eq!(esp.store_budget.event_log_max_items, 256);
}

#[test]
fn metric_source_count_is_explicitly_owned_by_each_profile_budget() {
    for (profile, expected) in [
        (ProfileId::EspEmbeddedSdk, 1),
        (ProfileId::EspStandaloneMemory, 1),
        (ProfileId::LinuxDeviceStandaloneMemory, 2),
        (ProfileId::LinuxDeviceEmbeddedSdk, 2),
        (ProfileId::DesktopMacosEmbeddedSdk, 2),
        (ProfileId::DesktopLinuxEmbeddedSdk, 2),
        (ProfileId::DesktopWindowsEmbeddedSdk, 2),
        (ProfileId::DesktopMacosStandaloneMemory, 2),
        (ProfileId::ServerLinuxMemoryGateway, 2),
        (ProfileId::DesktopMacosDevFull, 2),
        (ProfileId::DesktopWindowsDevFull, 2),
        (ProfileId::ServerLinuxDevFull, 2),
    ] {
        assert_eq!(
            compile_runtime_budget(full_resource_compiler_fixture(profile))
                .store_budget
                .metric_source_max_items,
            expected,
            "{profile:?}"
        );
    }
}

#[test]
fn retained_long_term_revision_cap_is_explicitly_profile_owned() {
    for (profile, expected) in [
        (ProfileId::EspStandaloneMemory, 4),
        (ProfileId::EspEmbeddedSdk, 4),
        (ProfileId::LinuxDeviceStandaloneMemory, 8),
        (ProfileId::LinuxDeviceEmbeddedSdk, 8),
        (ProfileId::DesktopMacosStandaloneMemory, 16),
        (ProfileId::DesktopMacosEmbeddedSdk, 8),
        (ProfileId::DesktopLinuxEmbeddedSdk, 8),
        (ProfileId::DesktopMacosDevFull, 32),
        (ProfileId::DesktopWindowsEmbeddedSdk, 8),
        (ProfileId::DesktopWindowsDevFull, 32),
        (ProfileId::ServerLinuxMemoryGateway, 32),
        (ProfileId::ServerLinuxDevFull, 32),
    ] {
        let ceiling = profile_budget_ceiling(profile)
            .governed_state_budget
            .max_retained_long_term_revisions_per_owner;
        assert_eq!(ceiling, expected, "{profile:?} retention ceiling drifted");
        let compiled = compile_runtime_budget(compiler_fixture(profile))
            .governed_state_budget
            .max_retained_long_term_revisions_per_owner;
        assert!(compiled > 0);
        assert!(
            compiled <= expected,
            "{profile:?} compiled retention cap exceeded its profile ceiling"
        );
    }
}

#[test]
fn runtime_skill_scope_and_lineage_caps_are_explicitly_profile_owned() {
    for (profile, expected_owners, expected_lineage) in [
        (ProfileId::EspStandaloneMemory, 64, 4),
        (ProfileId::EspEmbeddedSdk, 16, 4),
        (ProfileId::LinuxDeviceStandaloneMemory, 256, 8),
        (ProfileId::LinuxDeviceEmbeddedSdk, 128, 8),
        (ProfileId::DesktopMacosStandaloneMemory, 512, 16),
        (ProfileId::DesktopMacosEmbeddedSdk, 128, 8),
        (ProfileId::DesktopLinuxEmbeddedSdk, 128, 8),
        (ProfileId::DesktopMacosDevFull, 2048, 32),
        (ProfileId::DesktopWindowsEmbeddedSdk, 128, 8),
        (ProfileId::DesktopWindowsDevFull, 2048, 32),
        (ProfileId::ServerLinuxMemoryGateway, 1024, 32),
        (ProfileId::ServerLinuxDevFull, 2048, 32),
    ] {
        let ceiling = profile_budget_ceiling(profile).governed_state_budget;
        assert_eq!(
            ceiling.max_retained_runtime_skill_owners_per_scope, expected_owners,
            "{profile:?} runtime skill owner ceiling drifted"
        );
        assert_eq!(
            ceiling.max_runtime_skill_lineage_depth, expected_lineage,
            "{profile:?} runtime skill lineage ceiling drifted"
        );
        assert_eq!(
            ceiling.max_agent_tool_experience_owners_per_subject, expected_owners,
            "{profile:?} Agent Tool experience owner ceiling drifted"
        );
        assert_eq!(
            ceiling.max_agent_tool_experience_revisions_per_owner, expected_lineage,
            "{profile:?} Agent Tool experience revision ceiling drifted"
        );
        assert!(ceiling.max_agent_tool_experience_evidence_refs_per_owner > 0);
        let compiled = compile_runtime_budget(compiler_fixture(profile)).governed_state_budget;
        assert!(compiled.max_retained_runtime_skill_owners_per_scope > 0);
        assert!(
            compiled.max_retained_runtime_skill_owners_per_scope <= expected_owners,
            "{profile:?} compiled runtime skill owner cap exceeded its profile ceiling"
        );
        assert!(compiled.max_runtime_skill_lineage_depth > 0);
        assert!(
            compiled.max_runtime_skill_lineage_depth <= expected_lineage,
            "{profile:?} compiled runtime skill lineage cap exceeded its profile ceiling"
        );
        assert!(compiled.max_agent_tool_experience_owners_per_subject > 0);
        assert!(
            compiled.max_agent_tool_experience_owners_per_subject <= expected_owners,
            "{profile:?} compiled Agent Tool owner cap exceeded its profile ceiling"
        );
        assert!(compiled.max_agent_tool_experience_revisions_per_owner > 0);
        assert!(
            compiled.max_agent_tool_experience_revisions_per_owner <= expected_lineage,
            "{profile:?} compiled Agent Tool revision cap exceeded its profile ceiling"
        );
        assert!(compiled.max_agent_tool_experience_evidence_refs_per_owner > 0);
        assert!(
            compiled.max_agent_tool_experience_evidence_refs_per_owner
                <= ceiling.max_agent_tool_experience_evidence_refs_per_owner
        );
    }
}

#[test]
fn subject_soul_lifecycle_caps_are_positive_and_profile_owned() {
    for profile in [
        ProfileId::EspStandaloneMemory,
        ProfileId::EspEmbeddedSdk,
        ProfileId::LinuxDeviceStandaloneMemory,
        ProfileId::DesktopMacosStandaloneMemory,
        ProfileId::DesktopMacosEmbeddedSdk,
        ProfileId::DesktopLinuxEmbeddedSdk,
        ProfileId::DesktopMacosDevFull,
        ProfileId::DesktopWindowsEmbeddedSdk,
        ProfileId::DesktopWindowsDevFull,
        ProfileId::ServerLinuxMemoryGateway,
        ProfileId::ServerLinuxDevFull,
    ] {
        let ceiling = profile_budget_ceiling(profile).governed_state_budget;
        let compiled = compile_runtime_budget(compiler_fixture(profile)).governed_state_budget;
        for (name, value, maximum) in [
            (
                "manifest_entries",
                compiled.max_subject_soul_manifest_entries,
                ceiling.max_subject_soul_manifest_entries,
            ),
            (
                "revisions_per_generation",
                compiled.max_subject_soul_revisions_per_generation,
                ceiling.max_subject_soul_revisions_per_generation,
            ),
            (
                "generation_tombstones",
                compiled.max_subject_soul_generation_tombstones,
                ceiling.max_subject_soul_generation_tombstones,
            ),
            (
                "transaction_mutations",
                compiled.max_subject_soul_transaction_mutations,
                ceiling.max_subject_soul_transaction_mutations,
            ),
        ] {
            assert!(value > 0, "{profile:?} {name} must be positive");
            assert!(
                value <= maximum,
                "{profile:?} {name} exceeded its profile ceiling"
            );
        }
    }
}

#[test]
fn governed_state_full_resource_budget_matrix_is_exact_for_all_profiles() {
    for (profile, expected) in [
        (
            ProfileId::EspStandaloneMemory,
            (16, 16, 4, 64, 4, 8, 16, 8, 2, 4, 8),
        ),
        (
            ProfileId::EspEmbeddedSdk,
            (2, 4, 4, 16, 4, 2, 2, 4, 2, 2, 2),
        ),
        (
            ProfileId::LinuxDeviceStandaloneMemory,
            (187, 16, 8, 256, 8, 23, 46, 16, 4, 8, 8),
        ),
        (
            ProfileId::LinuxDeviceEmbeddedSdk,
            (64, 16, 8, 128, 8, 8, 16, 16, 4, 8, 8),
        ),
        (
            ProfileId::DesktopMacosStandaloneMemory,
            (312, 16, 16, 512, 16, 39, 78, 32, 8, 16, 8),
        ),
        (
            ProfileId::DesktopMacosEmbeddedSdk,
            (64, 16, 8, 128, 8, 8, 16, 8, 2, 4, 8),
        ),
        (
            ProfileId::DesktopMacosDevFull,
            (1250, 16, 32, 2048, 32, 156, 312, 64, 16, 32, 8),
        ),
        (
            ProfileId::DesktopLinuxEmbeddedSdk,
            (64, 16, 8, 128, 8, 8, 16, 8, 2, 4, 8),
        ),
        (
            ProfileId::DesktopWindowsEmbeddedSdk,
            (64, 16, 8, 128, 8, 8, 16, 8, 2, 4, 8),
        ),
        (
            ProfileId::DesktopWindowsDevFull,
            (1250, 16, 32, 2048, 32, 156, 312, 64, 16, 32, 8),
        ),
        (
            ProfileId::ServerLinuxMemoryGateway,
            (625, 16, 32, 1024, 32, 78, 156, 32, 8, 16, 8),
        ),
        (
            ProfileId::ServerLinuxDevFull,
            (1250, 16, 32, 2048, 32, 156, 312, 64, 16, 32, 8),
        ),
    ] {
        let budget =
            compile_runtime_budget(full_resource_compiler_fixture(profile)).governed_state_budget;
        let actual = (
            budget.max_validity_joins,
            budget.max_lineage_depth,
            budget.max_retained_long_term_revisions_per_owner,
            budget.max_retained_runtime_skill_owners_per_scope,
            budget.max_runtime_skill_lineage_depth,
            budget.max_as_of_candidates,
            budget.max_obsolete_decisions,
            budget.max_procedural_candidates,
            budget.max_premises_per_skill,
            budget.max_premise_evidence_reads,
            budget.max_state_transitions_per_write,
        );
        assert_eq!(actual, expected, "{profile:?} governed budget drifted");
    }
}

#[test]
fn evidence_document_exact_read_closes_one_admitted_transaction() {
    for profile in [
        ProfileId::EspStandaloneMemory,
        ProfileId::EspEmbeddedSdk,
        ProfileId::LinuxDeviceStandaloneMemory,
        ProfileId::DesktopMacosStandaloneMemory,
        ProfileId::DesktopMacosEmbeddedSdk,
        ProfileId::DesktopMacosDevFull,
        ProfileId::DesktopLinuxEmbeddedSdk,
        ProfileId::DesktopWindowsEmbeddedSdk,
        ProfileId::DesktopWindowsDevFull,
        ProfileId::ServerLinuxMemoryGateway,
        ProfileId::ServerLinuxDevFull,
    ] {
        let budget = compile_runtime_budget(compiler_fixture(profile)).evidence_document_budget;
        assert!(budget.max_documents_per_transaction > 0);
        assert_eq!(
            budget.max_documents_per_read, budget.max_documents_per_transaction,
            "{profile:?} cannot close one admitted evidence transaction in one snapshot"
        );
    }
}

#[test]
fn transcript_governance_budget_is_profile_specific() {
    let compact = compile_runtime_budget(compiler_fixture(ProfileId::EspEmbeddedSdk))
        .transcript_governance_budget;
    let server = compile_runtime_budget(compiler_fixture(ProfileId::ServerLinuxDevFull))
        .transcript_governance_budget;

    assert!(compact.transcript_page_size > 0);
    assert!(compact.host_refs_per_turn > 0);
    assert!(compact.max_attrs_per_turn > 0);
    assert!(compact.max_attrs_per_message > 0);
    assert!(compact.redaction_items_per_page > 0);
    assert!(compact.derived_refs_per_report > 0);
    assert!(compact.repair_issues_per_report > 0);
    assert!(compact.transcript_page_size < server.transcript_page_size);
    assert!(compact.max_attrs_per_turn < server.max_attrs_per_turn);
    assert!(compact.max_attrs_per_message < server.max_attrs_per_message);
    assert!(compact.derived_refs_per_report < server.derived_refs_per_report);
    assert!(compact.repair_issues_per_report < server.repair_issues_per_report);
}

#[test]
fn esp_firmware_without_psram_tightens_store_and_core_budgets() {
    let manifest = StaticPlatformManifest::for_profile(
        ProfileId::EspEmbeddedSdk,
        RuntimeStoreMedium::EmbeddedFlash,
    );
    let no_psram = compile_runtime_budget(RuntimeBudgetInput {
        profile: ProfileId::EspEmbeddedSdk,
        resource_snapshot: RuntimeResourceSnapshot::from_observation(
            RuntimeResourceProbeSource::FirmwareManifest,
            RuntimeResourceObservation {
                observed_at_unix_secs: 10,
                ttl_ms: 30_000,
                stale: false,
                pressure: PressureLevel::Normal,
                available_parallelism: Some(1),
                memory_total_bytes: None,
                memory_available_bytes: None,
                internal_heap_free_bytes: Some(112 * 1024),
                internal_heap_minimum_free_bytes: Some(88 * 1024),
                internal_heap_largest_block_bytes: Some(64 * 1024),
                psram_total_bytes: None,
                psram_free_bytes: None,
                psram_largest_block_bytes: None,
                storage_total_bytes: Some(8 * MB),
                storage_available_bytes: Some(6 * MB),
                unavailable_reason: None,
                unavailable_detail: None,
            },
        ),
        static_platform_manifest: manifest.clone(),
        provider_model_context_limit: None,
    });
    let with_psram = compile_runtime_budget(RuntimeBudgetInput {
        profile: ProfileId::EspEmbeddedSdk,
        resource_snapshot: RuntimeResourceSnapshot::from_observation(
            RuntimeResourceProbeSource::FirmwareManifest,
            RuntimeResourceObservation {
                observed_at_unix_secs: 10,
                ttl_ms: 30_000,
                stale: false,
                pressure: PressureLevel::Normal,
                available_parallelism: Some(2),
                memory_total_bytes: None,
                memory_available_bytes: None,
                internal_heap_free_bytes: Some(180 * 1024),
                internal_heap_minimum_free_bytes: Some(140 * 1024),
                internal_heap_largest_block_bytes: Some(128 * 1024),
                psram_total_bytes: Some(8 * MB),
                psram_free_bytes: Some(6 * MB),
                psram_largest_block_bytes: Some(4 * MB),
                storage_total_bytes: Some(16 * MB),
                storage_available_bytes: Some(12 * MB),
                unavailable_reason: None,
                unavailable_detail: None,
            },
        ),
        static_platform_manifest: manifest,
        provider_model_context_limit: None,
    });

    assert!(no_psram.limited_by.contains(&"esp_no_psram".to_string()));
    assert!(no_psram.limited_by.contains(&"memory_scale:25".to_string()));
    assert!(no_psram.store_budget.kv_max_entries < with_psram.store_budget.kv_max_entries);
    assert!(no_psram.store_budget.snapshot_max_bytes < with_psram.store_budget.snapshot_max_bytes);
    assert_eq!(with_psram.store_budget.kv_max_entries, 512);
    assert_eq!(
        no_psram
            .transcript_governance_budget
            .transcript_index_max_bytes,
        0
    );
    assert_eq!(
        no_psram
            .transcript_governance_budget
            .transcript_index_max_terms,
        0
    );
    assert_eq!(
        no_psram
            .transcript_governance_budget
            .tool_payload_blob_max_bytes,
        0
    );
    assert_eq!(
        with_psram
            .transcript_governance_budget
            .tool_payload_blob_max_bytes,
        0
    );
}

#[test]
fn unified_transcript_governance_budget_matrix_holds_for_all_12_profiles() {
    type ExpectedRow = (ProfileId, usize, usize, usize, usize, usize, usize, usize);
    let expected: &[ExpectedRow] = &[
        (
            ProfileId::EspEmbeddedSdk,
            4 * 1024,
            4 * 1024,
            0,
            0,
            512,
            0,
            4,
        ),
        (
            ProfileId::EspStandaloneMemory,
            4 * 1024,
            4 * 1024,
            0,
            0,
            512,
            0,
            8,
        ),
        (
            ProfileId::LinuxDeviceEmbeddedSdk,
            8 * 1024,
            64 * 1024,
            8 * 1024,
            256,
            2 * 1024,
            64 * 1024,
            16,
        ),
        (
            ProfileId::LinuxDeviceStandaloneMemory,
            16 * 1024,
            128 * 1024,
            8 * 1024,
            256,
            4 * 1024,
            128 * 1024,
            32,
        ),
        (
            ProfileId::DesktopMacosEmbeddedSdk,
            16 * 1024,
            256 * 1024,
            16 * 1024,
            512,
            4 * 1024,
            256 * 1024,
            32,
        ),
        (
            ProfileId::DesktopLinuxEmbeddedSdk,
            16 * 1024,
            256 * 1024,
            16 * 1024,
            512,
            4 * 1024,
            256 * 1024,
            32,
        ),
        (
            ProfileId::DesktopWindowsEmbeddedSdk,
            16 * 1024,
            256 * 1024,
            16 * 1024,
            512,
            4 * 1024,
            256 * 1024,
            32,
        ),
        (
            ProfileId::DesktopMacosStandaloneMemory,
            32 * 1024,
            512 * 1024,
            32 * 1024,
            1024,
            8 * 1024,
            512 * 1024,
            64,
        ),
        (
            ProfileId::ServerLinuxMemoryGateway,
            32 * 1024,
            1024 * 1024,
            32 * 1024,
            1024,
            8 * 1024,
            1024 * 1024,
            64,
        ),
        (
            ProfileId::DesktopMacosDevFull,
            64 * 1024,
            2 * 1024 * 1024,
            64 * 1024,
            2048,
            16 * 1024,
            2 * 1024 * 1024,
            128,
        ),
        (
            ProfileId::DesktopWindowsDevFull,
            64 * 1024,
            2 * 1024 * 1024,
            64 * 1024,
            2048,
            16 * 1024,
            2 * 1024 * 1024,
            128,
        ),
        (
            ProfileId::ServerLinuxDevFull,
            64 * 1024,
            2 * 1024 * 1024,
            64 * 1024,
            2048,
            16 * 1024,
            2 * 1024 * 1024,
            128,
        ),
    ];
    assert_eq!(expected.len(), 12);
    for &(
        profile,
        inline_text,
        message_max,
        index_bytes,
        index_terms,
        tool_inline,
        tool_blob,
        batch_items,
    ) in expected
    {
        let report = compile_runtime_budget(full_resource_compiler_fixture(profile));
        let tg = report.transcript_governance_budget;
        assert_eq!(
            tg.transcript_inline_text_max_bytes, inline_text,
            "{profile:?}"
        );
        assert_eq!(tg.transcript_message_max_bytes, message_max, "{profile:?}");
        assert_eq!(tg.transcript_index_max_bytes, index_bytes, "{profile:?}");
        assert_eq!(tg.transcript_index_max_terms, index_terms, "{profile:?}");
        assert_eq!(tg.tool_payload_inline_max_bytes, tool_inline, "{profile:?}");
        assert_eq!(tg.tool_payload_blob_max_bytes, tool_blob, "{profile:?}");
        assert_eq!(tg.max_items_per_append_batch, batch_items, "{profile:?}");
        let quarter_cap = report
            .store_budget
            .snapshot_max_bytes
            .min(report.store_budget.import_max_bytes)
            / 4;
        assert!(
            tg.transcript_message_max_bytes
                .max(tg.tool_payload_blob_max_bytes)
                <= quarter_cap,
            "{profile:?} violates snapshot/import quarter cap"
        );
        assert!(
            tg.transcript_inline_text_max_bytes <= report.adapter_budget.http_body_max_bytes / 2,
            "{profile:?} violates http body half cap"
        );
        let fallback = compile_runtime_budget(compiler_fixture(profile));
        let ftg = fallback.transcript_governance_budget;
        let f_quarter_cap = fallback
            .store_budget
            .snapshot_max_bytes
            .min(fallback.store_budget.import_max_bytes)
            / 4;
        assert!(
            ftg.transcript_message_max_bytes
                .max(ftg.tool_payload_blob_max_bytes)
                <= f_quarter_cap,
            "{profile:?} fallback violates snapshot/import quarter cap"
        );
        assert!(
            ftg.transcript_inline_text_max_bytes <= fallback.adapter_budget.http_body_max_bytes / 2,
            "{profile:?} fallback violates http body half cap"
        );
    }
}

#[test]
fn visual_perception_budget_tiers_clamp_blob_and_preserve_ttl() {
    for esp in [ProfileId::EspEmbeddedSdk, ProfileId::EspStandaloneMemory] {
        let report = compile_runtime_budget(full_resource_compiler_fixture(esp));
        assert_eq!(
            report.visual_perception_budget,
            VisualPerceptionRuntimeBudget::disabled(),
            "{esp:?}"
        );
    }

    let linux_embedded = compile_runtime_budget(full_resource_compiler_fixture(
        ProfileId::LinuxDeviceEmbeddedSdk,
    ));
    let v = linux_embedded.visual_perception_budget;
    assert_eq!(v.max_runtime_media_bytes, 8 * 1024 * 1024);
    assert_eq!(v.max_frames_per_stream, 16);
    assert_eq!(v.max_durable_media_bytes, 2 * 1024 * 1024);
    assert_eq!(v.max_final_request_bytes, 16 * 1024 * 1024);
    assert_eq!(v.max_ephemeral_messages, 16);
    assert_eq!(v.max_ephemeral_text_bytes, 32 * 1024);
    assert_eq!(v.media_ttl_secs, 300);
    assert_eq!(v.ephemeral_ttl_secs, 1800);
    assert_eq!(v.max_tracked_turns, 256);
    assert_eq!(v.turn_state_ttl_secs, 1800);

    let linux_standalone = compile_runtime_budget(full_resource_compiler_fixture(
        ProfileId::LinuxDeviceStandaloneMemory,
    ));
    assert_eq!(
        linux_standalone.visual_perception_budget.max_tracked_turns,
        512
    );
    assert_eq!(
        linux_standalone
            .visual_perception_budget
            .turn_state_ttl_secs,
        1800
    );
    assert_eq!(
        linux_standalone
            .visual_perception_budget
            .max_runtime_media_bytes,
        16 * 1024 * 1024
    );
    assert_eq!(
        linux_standalone
            .visual_perception_budget
            .max_frames_per_stream,
        32
    );
    assert_eq!(
        linux_standalone
            .visual_perception_budget
            .max_durable_media_bytes,
        4 * 1024 * 1024
    );

    for high in [
        ProfileId::DesktopMacosEmbeddedSdk,
        ProfileId::DesktopLinuxEmbeddedSdk,
        ProfileId::DesktopWindowsEmbeddedSdk,
        ProfileId::DesktopMacosStandaloneMemory,
        ProfileId::DesktopMacosDevFull,
        ProfileId::DesktopWindowsDevFull,
        ProfileId::ServerLinuxMemoryGateway,
        ProfileId::ServerLinuxDevFull,
    ] {
        let report = compile_runtime_budget(full_resource_compiler_fixture(high));
        assert_eq!(
            report.visual_perception_budget.max_runtime_media_bytes,
            32 * 1024 * 1024,
            "{high:?}"
        );
        assert_eq!(report.visual_perception_budget.max_frames_per_stream, 64);
        assert_eq!(
            report.visual_perception_budget.max_durable_media_bytes,
            8 * 1024 * 1024
        );
        assert_eq!(report.visual_perception_budget.max_tracked_turns, 1024);
        assert_eq!(report.visual_perception_budget.turn_state_ttl_secs, 1800);
    }

    // Fallback/pressure scaling preserves TTL and respects capacity floors.
    let mut scaled = compile_runtime_budget(compiler_fixture(ProfileId::LinuxDeviceEmbeddedSdk));
    assert_eq!(scaled.visual_perception_budget.media_ttl_secs, 300);
    assert_eq!(scaled.visual_perception_budget.ephemeral_ttl_secs, 1800);
    assert!(scaled.visual_perception_budget.max_runtime_media_bytes >= 1024 * 1024);
    assert!(scaled.visual_perception_budget.max_frames_per_stream >= 4);
    assert!(scaled.visual_perception_budget.max_durable_media_bytes >= 256 * 1024);
    assert!(scaled.visual_perception_budget.max_tracked_turns >= 64);
    assert_eq!(scaled.visual_perception_budget.turn_state_ttl_secs, 1800);

    // Tightening store blob_max_bytes clamps max_durable_media_bytes via recompile_store_derived_budgets.
    let mut tight_store = scaled.store_budget;
    tight_store.blob_max_bytes = 512 * 1024;
    apply_store_budget_ceiling_in_place(&mut scaled, tight_store, "test_tight_blob");
    assert_eq!(
        scaled.visual_perception_budget.max_durable_media_bytes,
        512 * 1024
    );
}
