#![allow(unused_imports)]
use super::*;

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn validate_facet_recall_budget(budget: FacetRecallRuntimeBudget) -> Result<()> {
    if budget.max_query_facets == 0
        || budget.max_facet_index_docs_read == 0
        || budget.max_facet_anchor_candidates == 0
        || budget.max_facet_expanded_candidates == 0
    {
        return Err(nonproduction_limits_error(
            "facet_recall_budget_has_zero_field",
        ));
    }
    Ok(())
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn validate_recall_delivery_budget(budget: RecallDeliveryRuntimeBudget) -> Result<()> {
    if budget.max_selected_candidates == 0
        || budget.max_rendered_capsules == 0
        || budget.max_capsule_chars == 0
        || budget.max_loss_ledger_entries == 0
    {
        return Err(nonproduction_limits_error(
            "recall_delivery_budget_has_zero_field",
        ));
    }
    if budget.max_rendered_capsules > budget.max_selected_candidates {
        return Err(nonproduction_limits_error(
            "rendered_capsules_exceed_selected_candidates",
        ));
    }
    Ok(())
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn validate_transcript_governance_budget(
    budget: TranscriptGovernanceBudget,
) -> Result<()> {
    if budget.transcript_page_size == 0
        || budget.host_refs_per_turn == 0
        || budget.max_attrs_per_turn == 0
        || budget.max_attrs_per_message == 0
        || budget.redaction_items_per_page == 0
        || budget.derived_refs_per_report == 0
        || budget.repair_issues_per_report == 0
        || budget.transcript_inline_text_max_bytes == 0
        || budget.transcript_message_max_bytes == 0
        || budget.tool_payload_inline_max_bytes == 0
        || budget.max_items_per_append_batch == 0
    {
        return Err(nonproduction_limits_error(
            "transcript_governance_budget_has_zero_field",
        ));
    }
    if budget.max_attrs_per_message > budget.max_attrs_per_turn {
        return Err(nonproduction_limits_error(
            "message_attrs_exceed_turn_attrs",
        ));
    }
    if (budget.transcript_index_max_bytes == 0) != (budget.transcript_index_max_terms == 0) {
        return Err(nonproduction_limits_error(
            "transcript_index_budget_must_disable_bytes_and_terms_together",
        ));
    }
    if budget.transcript_inline_text_max_bytes > budget.transcript_message_max_bytes {
        return Err(nonproduction_limits_error(
            "transcript_inline_text_exceeds_message_max",
        ));
    }
    if budget.tool_payload_blob_max_bytes > 0
        && budget.tool_payload_inline_max_bytes > budget.tool_payload_blob_max_bytes
    {
        return Err(nonproduction_limits_error(
            "tool_payload_inline_exceeds_blob_max",
        ));
    }
    Ok(())
}

pub(super) fn scale_optional_usize(ceiling: usize, scale: u32) -> usize {
    if ceiling == 0 {
        0
    } else {
        scale_usize(ceiling, scale).max(1)
    }
}

pub(super) fn clamp_visual_perception_budget(
    mut budget: VisualPerceptionRuntimeBudget,
    store_budget: StoreRuntimeBudget,
) -> VisualPerceptionRuntimeBudget {
    if budget.max_runtime_media_bytes == 0 {
        return VisualPerceptionRuntimeBudget::disabled();
    }
    budget.max_durable_media_bytes = budget
        .max_durable_media_bytes
        .min(store_budget.blob_max_bytes);
    budget
}

pub(super) fn compile_visual_perception_budget(
    ceiling: VisualPerceptionRuntimeBudget,
    source_scale: u32,
    store_budget: StoreRuntimeBudget,
) -> VisualPerceptionRuntimeBudget {
    if ceiling.max_runtime_media_bytes == 0 {
        return VisualPerceptionRuntimeBudget::disabled();
    }
    clamp_visual_perception_budget(
        VisualPerceptionRuntimeBudget {
            max_runtime_media_bytes: scale_usize(ceiling.max_runtime_media_bytes, source_scale)
                .max(1024 * 1024)
                .min(ceiling.max_runtime_media_bytes),
            max_frames_per_stream: scale_usize(ceiling.max_frames_per_stream, source_scale)
                .max(4)
                .min(ceiling.max_frames_per_stream),
            max_durable_media_bytes: scale_usize(ceiling.max_durable_media_bytes, source_scale)
                .max(256 * 1024)
                .min(ceiling.max_durable_media_bytes),
            max_final_request_bytes: scale_usize(ceiling.max_final_request_bytes, source_scale)
                .max(2 * 1024 * 1024)
                .min(ceiling.max_final_request_bytes),
            max_ephemeral_messages: scale_usize(ceiling.max_ephemeral_messages, source_scale)
                .max(4)
                .min(ceiling.max_ephemeral_messages),
            max_ephemeral_text_bytes: scale_usize(ceiling.max_ephemeral_text_bytes, source_scale)
                .max(4 * 1024)
                .min(ceiling.max_ephemeral_text_bytes),
            media_ttl_secs: ceiling.media_ttl_secs,
            ephemeral_ttl_secs: ceiling.ephemeral_ttl_secs,
            max_tracked_turns: scale_usize(ceiling.max_tracked_turns, source_scale)
                .max(64)
                .min(ceiling.max_tracked_turns),
            turn_state_ttl_secs: ceiling.turn_state_ttl_secs,
        },
        store_budget,
    )
}

pub(super) fn compile_transcript_governance_budget(
    ceiling: TranscriptGovernanceBudget,
    source_scale: u32,
    store_budget: StoreRuntimeBudget,
    adapter_budget: AdapterRuntimeBudget,
) -> TranscriptGovernanceBudget {
    clamp_transcript_governance_budget(
        TranscriptGovernanceBudget {
            transcript_page_size: scale_usize(ceiling.transcript_page_size, source_scale).max(1),
            host_refs_per_turn: scale_usize(ceiling.host_refs_per_turn, source_scale).max(1),
            max_attrs_per_turn: scale_usize(ceiling.max_attrs_per_turn, source_scale).max(1),
            max_attrs_per_message: scale_usize(ceiling.max_attrs_per_message, source_scale).max(1),
            redaction_items_per_page: scale_usize(ceiling.redaction_items_per_page, source_scale)
                .max(1),
            derived_refs_per_report: scale_usize(ceiling.derived_refs_per_report, source_scale)
                .max(1),
            repair_issues_per_report: scale_usize(ceiling.repair_issues_per_report, source_scale)
                .max(1),
            transcript_inline_text_max_bytes: scale_usize(
                ceiling.transcript_inline_text_max_bytes,
                source_scale,
            )
            .max(1),
            transcript_message_max_bytes: scale_usize(
                ceiling.transcript_message_max_bytes,
                source_scale,
            )
            .max(1),
            transcript_index_max_bytes: scale_optional_usize(
                ceiling.transcript_index_max_bytes,
                source_scale,
            ),
            transcript_index_max_terms: scale_optional_usize(
                ceiling.transcript_index_max_terms,
                source_scale,
            ),
            tool_payload_inline_max_bytes: scale_usize(
                ceiling.tool_payload_inline_max_bytes,
                source_scale,
            )
            .max(1),
            tool_payload_blob_max_bytes: scale_optional_usize(
                ceiling.tool_payload_blob_max_bytes,
                source_scale,
            ),
            max_items_per_append_batch: scale_usize(
                ceiling.max_items_per_append_batch,
                source_scale,
            )
            .max(2)
            .min(ceiling.max_items_per_append_batch),
        },
        store_budget,
        adapter_budget,
    )
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn min_transcript_governance_budget(
    compiled: TranscriptGovernanceBudget,
    ceiling: TranscriptGovernanceBudget,
) -> TranscriptGovernanceBudget {
    let transcript_message_max_bytes = compiled
        .transcript_message_max_bytes
        .min(ceiling.transcript_message_max_bytes);
    let transcript_inline_text_max_bytes = compiled
        .transcript_inline_text_max_bytes
        .min(ceiling.transcript_inline_text_max_bytes)
        .min(transcript_message_max_bytes);
    let (transcript_index_max_bytes, transcript_index_max_terms) =
        if compiled.transcript_index_max_bytes == 0
            || ceiling.transcript_index_max_bytes == 0
            || compiled.transcript_index_max_terms == 0
            || ceiling.transcript_index_max_terms == 0
        {
            (0, 0)
        } else {
            (
                compiled
                    .transcript_index_max_bytes
                    .min(ceiling.transcript_index_max_bytes),
                compiled
                    .transcript_index_max_terms
                    .min(ceiling.transcript_index_max_terms),
            )
        };
    let tool_payload_blob_max_bytes = compiled
        .tool_payload_blob_max_bytes
        .min(ceiling.tool_payload_blob_max_bytes);
    let tool_payload_inline_max_bytes = compiled
        .tool_payload_inline_max_bytes
        .min(ceiling.tool_payload_inline_max_bytes);
    let tool_payload_inline_max_bytes = if tool_payload_blob_max_bytes > 0 {
        tool_payload_inline_max_bytes.min(tool_payload_blob_max_bytes)
    } else {
        tool_payload_inline_max_bytes
    };
    TranscriptGovernanceBudget {
        transcript_page_size: compiled
            .transcript_page_size
            .min(ceiling.transcript_page_size),
        host_refs_per_turn: compiled.host_refs_per_turn.min(ceiling.host_refs_per_turn),
        max_attrs_per_turn: compiled.max_attrs_per_turn.min(ceiling.max_attrs_per_turn),
        max_attrs_per_message: compiled
            .max_attrs_per_message
            .min(ceiling.max_attrs_per_message),
        redaction_items_per_page: compiled
            .redaction_items_per_page
            .min(ceiling.redaction_items_per_page),
        derived_refs_per_report: compiled
            .derived_refs_per_report
            .min(ceiling.derived_refs_per_report),
        repair_issues_per_report: compiled
            .repair_issues_per_report
            .min(ceiling.repair_issues_per_report),
        transcript_inline_text_max_bytes,
        transcript_message_max_bytes,
        transcript_index_max_bytes,
        transcript_index_max_terms,
        tool_payload_inline_max_bytes,
        tool_payload_blob_max_bytes,
        max_items_per_append_batch: compiled
            .max_items_per_append_batch
            .min(ceiling.max_items_per_append_batch),
    }
}

pub(super) fn clamp_transcript_governance_budget(
    mut budget: TranscriptGovernanceBudget,
    store_budget: StoreRuntimeBudget,
    adapter_budget: AdapterRuntimeBudget,
) -> TranscriptGovernanceBudget {
    let blob_quarter_cap = (store_budget
        .snapshot_max_bytes
        .min(store_budget.import_max_bytes)
        / 4)
    .max(1);
    let http_half_cap = (adapter_budget.http_body_max_bytes / 2).max(1);
    budget.transcript_message_max_bytes = budget
        .transcript_message_max_bytes
        .min(blob_quarter_cap)
        .max(1);
    budget.transcript_inline_text_max_bytes = budget
        .transcript_inline_text_max_bytes
        .min(budget.transcript_message_max_bytes)
        .min(http_half_cap)
        .max(1);
    if budget.tool_payload_blob_max_bytes > 0 {
        budget.tool_payload_blob_max_bytes = budget
            .tool_payload_blob_max_bytes
            .min(blob_quarter_cap)
            .max(1);
        budget.tool_payload_inline_max_bytes = budget
            .tool_payload_inline_max_bytes
            .min(budget.tool_payload_blob_max_bytes)
            .max(1);
    } else {
        budget.tool_payload_inline_max_bytes = budget
            .tool_payload_inline_max_bytes
            .min(http_half_cap)
            .max(1);
    }
    budget
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn validate_store_budget(budget: StoreRuntimeBudget, stage: &'static str) -> Result<()> {
    if budget.metric_source_max_items == 0
        || budget.event_log_max_items == 0
        || budget.kv_max_entries == 0
        || budget.blob_max_bytes == 0
        || budget.snapshot_max_bytes < 2
        || budget.logical_namespace_max_bytes == 0
        || budget.logical_key_max_bytes == 0
        || budget.event_record_key_max_bytes == 0
        || budget.export_max_bytes == 0
        || budget.import_max_bytes == 0
    {
        return Err(Error::config(
            stage,
            "store_budget_has_zero_or_invalid_field",
        ));
    }
    if budget.logical_key_max_bytes < budget.logical_namespace_max_bytes
        || budget.event_record_key_max_bytes < budget.logical_namespace_max_bytes
    {
        return Err(Error::config(
            stage,
            "store_key_budget_is_smaller_than_namespace_budget",
        ));
    }
    if budget.kv_max_entries < EVIDENCE_DOCUMENT_KV_ENTRY_ENVELOPE_PER_DOCUMENT {
        return Err(Error::config(
            stage,
            "store_kv_budget_cannot_hold_evidence_document_envelope",
        ));
    }
    Ok(())
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn nonproduction_limits_error(reason: &'static str) -> Error {
    Error::config("runtime_budget_nonproduction_limits", reason)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn store_budget_is_at_least(
    candidate: StoreRuntimeBudget,
    floor: StoreRuntimeBudget,
) -> bool {
    candidate.metric_source_max_items >= floor.metric_source_max_items
        && candidate.event_log_max_items >= floor.event_log_max_items
        && candidate.kv_max_entries >= floor.kv_max_entries
        && candidate.blob_max_bytes >= floor.blob_max_bytes
        && candidate.snapshot_max_bytes >= floor.snapshot_max_bytes
        && candidate.logical_namespace_max_bytes >= floor.logical_namespace_max_bytes
        && candidate.logical_key_max_bytes >= floor.logical_key_max_bytes
        && candidate.event_record_key_max_bytes >= floor.event_record_key_max_bytes
        && candidate.export_max_bytes >= floor.export_max_bytes
        && candidate.import_max_bytes >= floor.import_max_bytes
}

pub(super) fn compile_evidence_document_budget(
    memory_core_budget: MemoryCoreBudget,
    runtime_job_budget: RuntimeJobBudget,
    store_budget: StoreRuntimeBudget,
    working_set: StoreWorkingSetBudget,
) -> EvidenceDocumentRuntimeBudget {
    let max_total_bytes_per_transaction = store_budget.snapshot_max_bytes / 2;
    let max_document_bytes =
        max_total_bytes_per_transaction.min(MAX_GOVERNED_EVIDENCE_DOCUMENT_BYTES);
    let max_document_body_bytes = max_document_bytes.min(MAX_GOVERNED_EVIDENCE_DOCUMENT_BODY_BYTES);
    let max_documents_per_transaction = runtime_job_budget
        .maintenance_batch_max_items
        .min(working_set.max_transaction_events)
        .min(
            working_set.max_transaction_addresses
                / EVIDENCE_DOCUMENT_KV_ENTRY_ENVELOPE_PER_DOCUMENT,
        )
        .max(1);
    EvidenceDocumentRuntimeBudget {
        max_document_bytes,
        max_document_body_bytes,
        max_chunk_bytes: max_document_body_bytes.min(MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNK_BYTES),
        max_chunks_per_document: memory_core_budget
            .recall_working_set_max_items
            .min(MAX_GOVERNED_EVIDENCE_DOCUMENT_CHUNKS),
        max_documents_per_transaction,
        // Exact post-write closure verifies one admitted transaction through one
        // immutable snapshot. Facet expansion keeps its own independent budget.
        max_documents_per_read: max_documents_per_transaction,
        max_total_bytes_per_transaction,
    }
}

#[inline(never)]
pub(super) fn finalize_runtime_budget_report_id_in_place(report: &mut RuntimeBudgetReport) {
    report.report_id.clear();
    let payload = crate::compact_runtime::json::to_vec(report)
        .expect("RuntimeBudgetReport serialization is a compiler invariant");
    let mut hasher = Sha256::new();
    hasher.update(b"beetle-memory:runtime-budget-report:v2");
    hasher.update((payload.len() as u64).to_le_bytes());
    hasher.update(payload);
    report.report_id = format!("rtb-v2-{:x}", hasher.finalize());
}

#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(super) fn finalize_runtime_budget_report_id(
    mut report: RuntimeBudgetReport,
) -> RuntimeBudgetReport {
    finalize_runtime_budget_report_id_in_place(&mut report);
    report
}

pub(super) fn scale_usize(value: usize, percent: u32) -> usize {
    value.saturating_mul(percent as usize) / 100
}

pub(super) fn pressure_scale(pressure: PressureLevel) -> u32 {
    match pressure {
        PressureLevel::Normal => 100,
        PressureLevel::Cautious => 60,
        PressureLevel::Critical => 35,
    }
}

pub(super) fn memory_scale(
    snapshot: &RuntimeResourceSnapshot,
    manifest: &StaticPlatformManifest,
) -> u32 {
    if manifest.deployment_target == TargetFeature::Esp && snapshot.memory_available_bytes.is_none()
    {
        let Some(internal_free) = snapshot.internal_heap_free_bytes else {
            return 50;
        };
        if let Some(psram_free) = snapshot.psram_free_bytes {
            if internal_free < 96 * 1024 || psram_free <= manifest.memory_floor_bytes {
                return 50;
            }
            if psram_free <= manifest.memory_floor_bytes.saturating_mul(2) {
                return 75;
            }
            return 100;
        }
        return if internal_free <= 128 * 1024 { 25 } else { 35 };
    }
    let Some(available) = snapshot
        .memory_available_bytes
        .or(snapshot.psram_free_bytes)
        .or(snapshot.internal_heap_free_bytes)
    else {
        return 50;
    };
    if available <= manifest.memory_floor_bytes {
        return 50;
    }
    if available <= manifest.memory_floor_bytes.saturating_mul(2) {
        return 75;
    }
    100
}

pub(super) fn storage_scale(
    snapshot: &RuntimeResourceSnapshot,
    manifest: &StaticPlatformManifest,
) -> u32 {
    let Some(available) = snapshot.storage_available_bytes else {
        return 60;
    };
    if available <= manifest.storage_floor_bytes {
        return 50;
    }
    if available <= manifest.storage_floor_bytes.saturating_mul(2) {
        return 75;
    }
    100
}

#[derive(Clone, Copy)]
pub(super) struct ProfileBudgetCeiling {
    pub(super) memory_floor_bytes: u64,
    pub(super) store_working_set: StoreWorkingSetBudget,
    pub(super) storage_floor_bytes: u64,
    pub(super) memory_core_budget: MemoryCoreBudget,
    pub(super) graph_expansion_budget: GraphExpansionRuntimeBudget,
    pub(super) facet_recall_budget: FacetRecallRuntimeBudget,
    pub(super) recall_delivery_budget: RecallDeliveryRuntimeBudget,
    pub(super) governed_state_budget: GovernedStateRuntimeBudget,
    pub(super) store_budget: StoreRuntimeBudget,
    pub(super) adapter_budget: AdapterRuntimeBudget,
    pub(super) projection_source_budget: ProjectionSourceBudget,
    pub(super) projection_render_budget: ProjectionRenderBudget,
    pub(super) maintenance_budget: MaintenanceBudget,
    pub(super) runtime_job_budget: RuntimeJobBudget,
    pub(super) llm_gateway_budget: LlmGatewayBudget,
    pub(super) transcript_governance_budget: TranscriptGovernanceBudget,
    pub(super) visual_perception_budget: VisualPerceptionRuntimeBudget,
    pub(super) p0_min_records: usize,
    pub(super) p0_min_recall_items: usize,
    pub(super) p0_min_events: usize,
    pub(super) p0_min_blob_bytes: usize,
    pub(super) p0_min_snapshot_bytes: usize,
    pub(super) p0_min_http_body_bytes: usize,
    pub(super) p0_min_wss_frame_bytes: usize,
    pub(super) p0_min_projection_source_chars: usize,
    pub(super) p0_min_projection_render_chars: usize,
    pub(super) p0_min_maintenance_chars: usize,
    pub(super) p0_min_maintenance_bytes: usize,
}

const DESKTOP_AND_SERVER_VISUAL_BUDGET: VisualPerceptionRuntimeBudget =
    VisualPerceptionRuntimeBudget {
        max_runtime_media_bytes: 32 * 1024 * 1024,
        max_frames_per_stream: 64,
        max_durable_media_bytes: 8 * 1024 * 1024,
        max_final_request_bytes: 64 * 1024 * 1024,
        max_ephemeral_messages: 32,
        max_ephemeral_text_bytes: 64 * 1024,
        media_ttl_secs: 300,
        ephemeral_ttl_secs: 1800,
        max_tracked_turns: 1024,
        turn_state_ttl_secs: 1800,
    };

const LINUX_DEVICE_EMBEDDED_VISUAL_BUDGET: VisualPerceptionRuntimeBudget =
    VisualPerceptionRuntimeBudget {
        max_runtime_media_bytes: 8 * 1024 * 1024,
        max_frames_per_stream: 16,
        max_durable_media_bytes: 2 * 1024 * 1024,
        max_final_request_bytes: 16 * 1024 * 1024,
        max_ephemeral_messages: 16,
        max_ephemeral_text_bytes: 32 * 1024,
        media_ttl_secs: 300,
        ephemeral_ttl_secs: 1800,
        max_tracked_turns: 256,
        turn_state_ttl_secs: 1800,
    };

const LINUX_DEVICE_STANDALONE_VISUAL_BUDGET: VisualPerceptionRuntimeBudget =
    VisualPerceptionRuntimeBudget {
        max_runtime_media_bytes: 16 * 1024 * 1024,
        max_frames_per_stream: 32,
        max_durable_media_bytes: 4 * 1024 * 1024,
        max_final_request_bytes: 32 * 1024 * 1024,
        max_ephemeral_messages: 24,
        max_ephemeral_text_bytes: 48 * 1024,
        media_ttl_secs: 300,
        ephemeral_ttl_secs: 1800,
        max_tracked_turns: 512,
        turn_state_ttl_secs: 1800,
    };

pub(super) const fn profile_budget_ceiling(profile: ProfileId) -> ProfileBudgetCeiling {
    match profile {
        ProfileId::EspEmbeddedSdk => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(256 * 1024, 512, 256),
            memory_floor_bytes: 2 * MB,
            storage_floor_bytes: 4 * MB,
            records: 512,
            retained_long_term_revisions_per_owner: 4,
            retained_runtime_skill_owners_per_scope: 16,
            runtime_skill_lineage_depth: 4,
            events: 256,
            metric_source_max_items: 1,
            blob_max_bytes: 1024 * 1024,
            snapshot_max_bytes: 256 * 1024,
            http_body_max_bytes: 8 * 1024,
            llm_response_max_bytes: 64 * 1024,
            source_chars: 1024,
            render_chars: 2048,
            maintenance_chars: 1024,
            runtime_cache_max_runtimes: 8,
            wss_subscriptions: 4,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 4 * 1024,
            transcript_message_max_bytes: 4 * 1024,
            transcript_index_max_bytes: 0,
            transcript_index_max_terms: 0,
            tool_payload_inline_max_bytes: 512,
            tool_payload_blob_max_bytes: 0,
            max_items_per_append_batch: 4,
            visual_perception_budget: VisualPerceptionRuntimeBudget::disabled(),
        }),
        ProfileId::EspStandaloneMemory => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(MB, 1024, 512),
            memory_floor_bytes: 4 * MB,
            storage_floor_bytes: 8 * MB,
            records: 4096,
            retained_long_term_revisions_per_owner: 4,
            retained_runtime_skill_owners_per_scope: 64,
            runtime_skill_lineage_depth: 4,
            events: 2048,
            metric_source_max_items: 1,
            blob_max_bytes: 4 * 1024 * 1024,
            snapshot_max_bytes: 1024 * 1024,
            http_body_max_bytes: 16 * 1024,
            llm_response_max_bytes: 256 * 1024,
            source_chars: 2048,
            render_chars: 4096,
            maintenance_chars: 2048,
            runtime_cache_max_runtimes: 16,
            wss_subscriptions: 8,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 4 * 1024,
            transcript_message_max_bytes: 4 * 1024,
            transcript_index_max_bytes: 0,
            transcript_index_max_terms: 0,
            tool_payload_inline_max_bytes: 512,
            tool_payload_blob_max_bytes: 0,
            max_items_per_append_batch: 8,
            visual_perception_budget: VisualPerceptionRuntimeBudget::disabled(),
        }),
        ProfileId::LinuxDeviceEmbeddedSdk => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(8 * MB, 2048, 1024),
            memory_floor_bytes: 256 * MB,
            storage_floor_bytes: 128 * MB,
            records: 4096,
            retained_long_term_revisions_per_owner: 8,
            retained_runtime_skill_owners_per_scope: 128,
            runtime_skill_lineage_depth: 8,
            events: 2048,
            metric_source_max_items: 2,
            blob_max_bytes: 8 * 1024 * 1024,
            snapshot_max_bytes: 2 * 1024 * 1024,
            http_body_max_bytes: 32 * 1024,
            llm_response_max_bytes: 512 * 1024,
            source_chars: 4096,
            render_chars: 8192,
            maintenance_chars: 4096,
            runtime_cache_max_runtimes: 16,
            wss_subscriptions: 8,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 8 * 1024,
            transcript_message_max_bytes: 64 * 1024,
            transcript_index_max_bytes: 8 * 1024,
            transcript_index_max_terms: 256,
            tool_payload_inline_max_bytes: 2 * 1024,
            tool_payload_blob_max_bytes: 64 * 1024,
            max_items_per_append_batch: 16,
            visual_perception_budget: LINUX_DEVICE_EMBEDDED_VISUAL_BUDGET,
        }),
        ProfileId::LinuxDeviceStandaloneMemory => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(16 * MB, 4096, 2048),
            memory_floor_bytes: 512 * MB,
            storage_floor_bytes: 256 * MB,
            records: 12_000,
            retained_long_term_revisions_per_owner: 8,
            retained_runtime_skill_owners_per_scope: 256,
            runtime_skill_lineage_depth: 8,
            events: 4096,
            metric_source_max_items: 2,
            blob_max_bytes: 16 * 1024 * 1024,
            snapshot_max_bytes: 4 * 1024 * 1024,
            http_body_max_bytes: 64 * 1024,
            llm_response_max_bytes: 1024 * 1024,
            source_chars: 4096,
            render_chars: 8192,
            maintenance_chars: 4096,
            runtime_cache_max_runtimes: 32,
            wss_subscriptions: 16,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 16 * 1024,
            transcript_message_max_bytes: 128 * 1024,
            transcript_index_max_bytes: 8 * 1024,
            transcript_index_max_terms: 256,
            tool_payload_inline_max_bytes: 4 * 1024,
            tool_payload_blob_max_bytes: 128 * 1024,
            max_items_per_append_batch: 32,
            visual_perception_budget: LINUX_DEVICE_STANDALONE_VISUAL_BUDGET,
        }),
        ProfileId::DesktopMacosEmbeddedSdk
        | ProfileId::DesktopLinuxEmbeddedSdk
        | ProfileId::DesktopWindowsEmbeddedSdk => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(32 * MB, 4096, 4096),
            memory_floor_bytes: 512 * MB,
            storage_floor_bytes: 256 * MB,
            records: 4096,
            retained_long_term_revisions_per_owner: 8,
            retained_runtime_skill_owners_per_scope: 128,
            runtime_skill_lineage_depth: 8,
            events: 8192,
            metric_source_max_items: 2,
            blob_max_bytes: 8 * 1024 * 1024,
            snapshot_max_bytes: 2 * 1024 * 1024,
            http_body_max_bytes: 32 * 1024,
            llm_response_max_bytes: 512 * 1024,
            source_chars: 2048,
            render_chars: 4096,
            maintenance_chars: 2048,
            runtime_cache_max_runtimes: 16,
            wss_subscriptions: 8,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 16 * 1024,
            transcript_message_max_bytes: 256 * 1024,
            transcript_index_max_bytes: 16 * 1024,
            transcript_index_max_terms: 512,
            tool_payload_inline_max_bytes: 4 * 1024,
            tool_payload_blob_max_bytes: 256 * 1024,
            max_items_per_append_batch: 32,
            visual_perception_budget: DESKTOP_AND_SERVER_VISUAL_BUDGET,
        }),
        ProfileId::DesktopMacosStandaloneMemory => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(64 * MB, 8192, 8192),
            memory_floor_bytes: 1024 * MB,
            storage_floor_bytes: 512 * MB,
            records: 20_000,
            retained_long_term_revisions_per_owner: 16,
            retained_runtime_skill_owners_per_scope: 512,
            runtime_skill_lineage_depth: 16,
            events: 8192,
            metric_source_max_items: 2,
            blob_max_bytes: 32 * 1024 * 1024,
            snapshot_max_bytes: 8 * 1024 * 1024,
            http_body_max_bytes: 96 * 1024,
            llm_response_max_bytes: 2 * 1024 * 1024,
            source_chars: 8192,
            render_chars: 12_288,
            maintenance_chars: 8192,
            runtime_cache_max_runtimes: 64,
            wss_subscriptions: 32,
            graph_max_hops: 1,
            graph_default_recall_multi_hop_allowed: false,
            graph_eval_recall_multi_hop_allowed: false,
            transcript_inline_text_max_bytes: 32 * 1024,
            transcript_message_max_bytes: 512 * 1024,
            transcript_index_max_bytes: 32 * 1024,
            transcript_index_max_terms: 1024,
            tool_payload_inline_max_bytes: 8 * 1024,
            tool_payload_blob_max_bytes: 512 * 1024,
            max_items_per_append_batch: 64,
            visual_perception_budget: DESKTOP_AND_SERVER_VISUAL_BUDGET,
        }),
        ProfileId::ServerLinuxMemoryGateway => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(96 * MB, 16_384, 8192),
            memory_floor_bytes: 1024 * MB,
            storage_floor_bytes: 1024 * MB,
            records: 40_000,
            retained_long_term_revisions_per_owner: 32,
            retained_runtime_skill_owners_per_scope: 1024,
            runtime_skill_lineage_depth: 32,
            events: 16_384,
            metric_source_max_items: 2,
            blob_max_bytes: 64 * 1024 * 1024,
            snapshot_max_bytes: 16 * 1024 * 1024,
            http_body_max_bytes: 128 * 1024,
            llm_response_max_bytes: 8 * 1024 * 1024,
            source_chars: 8192,
            render_chars: 16_384,
            maintenance_chars: 8192,
            runtime_cache_max_runtimes: 128,
            wss_subscriptions: 64,
            graph_max_hops: 2,
            graph_default_recall_multi_hop_allowed: true,
            graph_eval_recall_multi_hop_allowed: true,
            transcript_inline_text_max_bytes: 32 * 1024,
            transcript_message_max_bytes: 1024 * 1024,
            transcript_index_max_bytes: 32 * 1024,
            transcript_index_max_terms: 1024,
            tool_payload_inline_max_bytes: 8 * 1024,
            tool_payload_blob_max_bytes: 1024 * 1024,
            max_items_per_append_batch: 64,
            visual_perception_budget: DESKTOP_AND_SERVER_VISUAL_BUDGET,
        }),
        ProfileId::DesktopMacosDevFull
        | ProfileId::DesktopWindowsDevFull
        | ProfileId::ServerLinuxDevFull => profile_budget(ProfileBudgetSpec {
            store_working_set: StoreWorkingSetBudget::new(128 * MB, 16_384, 16_384),
            memory_floor_bytes: 2048 * MB,
            storage_floor_bytes: 2048 * MB,
            records: 80_000,
            retained_long_term_revisions_per_owner: 32,
            retained_runtime_skill_owners_per_scope: 2048,
            runtime_skill_lineage_depth: 32,
            events: 32_768,
            metric_source_max_items: 2,
            blob_max_bytes: 128 * 1024 * 1024,
            snapshot_max_bytes: 32 * 1024 * 1024,
            http_body_max_bytes: 256 * 1024,
            llm_response_max_bytes: 16 * 1024 * 1024,
            source_chars: 16_384,
            render_chars: 32_768,
            maintenance_chars: 16_384,
            runtime_cache_max_runtimes: 256,
            wss_subscriptions: 128,
            graph_max_hops: 2,
            graph_default_recall_multi_hop_allowed: true,
            graph_eval_recall_multi_hop_allowed: true,
            transcript_inline_text_max_bytes: 64 * 1024,
            transcript_message_max_bytes: 2 * 1024 * 1024,
            transcript_index_max_bytes: 64 * 1024,
            transcript_index_max_terms: 2048,
            tool_payload_inline_max_bytes: 16 * 1024,
            tool_payload_blob_max_bytes: 2 * 1024 * 1024,
            max_items_per_append_batch: 128,
            visual_perception_budget: DESKTOP_AND_SERVER_VISUAL_BUDGET,
        }),
    }
}

pub(super) const MB: u64 = 1024 * 1024;

pub(super) struct ProfileBudgetSpec {
    pub(super) memory_floor_bytes: u64,
    pub(super) store_working_set: StoreWorkingSetBudget,
    pub(super) storage_floor_bytes: u64,
    pub(super) records: usize,
    pub(super) retained_long_term_revisions_per_owner: usize,
    pub(super) retained_runtime_skill_owners_per_scope: usize,
    pub(super) runtime_skill_lineage_depth: usize,
    pub(super) events: usize,
    pub(super) metric_source_max_items: usize,
    pub(super) blob_max_bytes: usize,
    pub(super) snapshot_max_bytes: usize,
    pub(super) http_body_max_bytes: usize,
    pub(super) llm_response_max_bytes: usize,
    pub(super) source_chars: usize,
    pub(super) render_chars: usize,
    pub(super) maintenance_chars: usize,
    pub(super) runtime_cache_max_runtimes: usize,
    pub(super) wss_subscriptions: usize,
    pub(super) graph_max_hops: u8,
    pub(super) graph_default_recall_multi_hop_allowed: bool,
    pub(super) graph_eval_recall_multi_hop_allowed: bool,
    pub(super) transcript_inline_text_max_bytes: usize,
    pub(super) transcript_message_max_bytes: usize,
    pub(super) transcript_index_max_bytes: usize,
    pub(super) transcript_index_max_terms: usize,
    pub(super) tool_payload_inline_max_bytes: usize,
    pub(super) tool_payload_blob_max_bytes: usize,
    pub(super) max_items_per_append_batch: usize,
    pub(super) visual_perception_budget: VisualPerceptionRuntimeBudget,
}

pub(super) const fn profile_budget(spec: ProfileBudgetSpec) -> ProfileBudgetCeiling {
    ProfileBudgetCeiling {
        memory_floor_bytes: spec.memory_floor_bytes,
        store_working_set: spec.store_working_set,
        storage_floor_bytes: spec.storage_floor_bytes,
        memory_core_budget: MemoryCoreBudget {
            profile_max_records: spec.records,
            recall_working_set_max_items: max_usize(spec.records / 16, 16),
            long_term_scan_max_items: max_usize(spec.records / 8, 32),
        },
        graph_expansion_budget: GraphExpansionRuntimeBudget {
            max_hops: spec.graph_max_hops,
            max_seed_candidates: max_usize(spec.records / 64, 4),
            max_expanded_candidates: max_usize(spec.records / 128, 8),
            max_neighbors_per_candidate: max_usize(spec.records / 512, 2),
            max_graph_nodes_loaded: max_usize(spec.records / 16, 16),
            max_graph_edges_loaded: max_usize(spec.records / 8, 32),
            max_backlinks_loaded: max_usize(spec.records / 8, 32),
            compact_graph_node_limit: if spec.records >= 4096 { 32 } else { 16 },
            compact_graph_edge_limit: if spec.records >= 4096 { 32 } else { 16 },
            default_recall_multi_hop_allowed: spec.graph_default_recall_multi_hop_allowed,
            eval_recall_multi_hop_allowed: spec.graph_eval_recall_multi_hop_allowed,
        },
        facet_recall_budget: FacetRecallRuntimeBudget {
            max_query_facets: {
                let raw = max_usize(spec.source_chars / 128, 8);
                if raw > 64 {
                    64
                } else {
                    raw
                }
            },
            max_facet_index_docs_read: max_usize(spec.records / 8, 32),
            max_facet_anchor_candidates: max_usize(spec.records / 128, 8),
            max_facet_expanded_candidates: max_usize(spec.records / 256, 8),
        },
        recall_delivery_budget: RecallDeliveryRuntimeBudget {
            max_selected_candidates: max_usize(spec.source_chars / 128, 8),
            max_rendered_capsules: max_usize(spec.source_chars / 512, 2),
            max_capsule_chars: max_usize(spec.render_chars / 3, 256),
            max_loss_ledger_entries: max_usize(spec.source_chars / 256, 4),
        },
        governed_state_budget: GovernedStateRuntimeBudget {
            max_validity_joins: if spec.memory_floor_bytes <= 4 * MB {
                max_usize(spec.records / 256, 2)
            } else {
                max_usize(spec.records / 64, 8)
            },
            max_lineage_depth: if spec.records >= 4096 { 16 } else { 4 },
            max_retained_long_term_revisions_per_owner: spec.retained_long_term_revisions_per_owner,
            max_retained_runtime_skill_owners_per_scope: spec
                .retained_runtime_skill_owners_per_scope,
            max_runtime_skill_lineage_depth: spec.runtime_skill_lineage_depth,
            max_agent_tool_experience_owners_per_subject: spec
                .retained_runtime_skill_owners_per_scope,
            max_agent_tool_experience_revisions_per_owner: spec.runtime_skill_lineage_depth,
            max_agent_tool_experience_evidence_refs_per_owner: max_usize(
                spec.source_chars / 128,
                8,
            ),
            max_as_of_candidates: max_usize(spec.records / 512, 2),
            max_obsolete_decisions: max_usize(spec.records / 256, 2),
            max_procedural_candidates: max_usize(spec.source_chars / 256, 2),
            max_premises_per_skill: max_usize(spec.source_chars / 1024, 2),
            max_premise_evidence_reads: max_usize(spec.source_chars / 512, 2),
            max_state_transitions_per_write: if spec.records >= 4096 { 8 } else { 2 },
            max_subject_soul_manifest_entries: max_usize(spec.records / 16, 16),
            max_subject_soul_revisions_per_generation: spec.retained_long_term_revisions_per_owner,
            max_subject_soul_generation_tombstones: if spec.records >= 4096 { 8 } else { 2 },
            max_subject_soul_transaction_mutations: max_usize(spec.records / 128, 16),
        },
        store_budget: StoreRuntimeBudget {
            metric_source_max_items: spec.metric_source_max_items,
            event_log_max_items: spec.events,
            kv_max_entries: spec.records,
            blob_max_bytes: spec.blob_max_bytes,
            snapshot_max_bytes: spec.snapshot_max_bytes,
            logical_namespace_max_bytes: 96,
            logical_key_max_bytes: max_usize(spec.snapshot_max_bytes / 1024, 512),
            event_record_key_max_bytes: max_usize(spec.snapshot_max_bytes / 1024, 512),
            export_max_bytes: spec.snapshot_max_bytes,
            import_max_bytes: spec.snapshot_max_bytes,
        },
        adapter_budget: AdapterRuntimeBudget {
            http_header_max_bytes: 16 * 1024,
            http_body_max_bytes: spec.http_body_max_bytes,
            wss_frame_max_bytes: spec.http_body_max_bytes,
            wss_max_subscriptions: spec.wss_subscriptions,
            wss_session_max_frames: max_usize(spec.wss_subscriptions.saturating_mul(8), 8),
        },
        projection_source_budget: ProjectionSourceBudget {
            context_assembly_max_chars: spec.source_chars,
            recent_messages_limit: max_usize(spec.source_chars / 256, 4),
            recall_candidate_max_items: max_usize(spec.source_chars / 256, 4),
        },
        projection_render_budget: ProjectionRenderBudget {
            system_block_max_chars: spec.render_chars,
            provider_prompt_max_chars: None,
        },
        maintenance_budget: MaintenanceBudget {
            user_input_max_chars: spec.maintenance_chars,
            user_input_max_bytes: spec.maintenance_chars * 2,
            reply_input_max_chars: spec.maintenance_chars,
            reply_input_max_bytes: spec.maintenance_chars * 2,
        },
        runtime_job_budget: RuntimeJobBudget {
            max_concurrent_jobs: max_usize(spec.runtime_cache_max_runtimes / 4, 1),
            max_background_jobs: max_usize(spec.runtime_cache_max_runtimes / 8, 1),
            maintenance_batch_max_items: max_usize(spec.records / 64, 4),
        },
        llm_gateway_budget: LlmGatewayBudget {
            runtime_cache_max_runtimes: spec.runtime_cache_max_runtimes,
            projection_render_max_chars: spec.render_chars,
            recent_messages_limit: max_usize(spec.source_chars / 256, 4),
            maintenance_user_max_chars: spec.maintenance_chars,
            maintenance_reply_max_chars: spec.maintenance_chars,
            buffered_json_max_bytes: spec.llm_response_max_bytes,
            stream_chunk_max_bytes: spec.http_body_max_bytes,
            stream_event_max_bytes: spec.http_body_max_bytes,
            stream_max_events: spec.events,
            response_body_max_bytes: spec.llm_response_max_bytes,
        },
        transcript_governance_budget: TranscriptGovernanceBudget {
            transcript_page_size: max_usize(spec.source_chars / 256, 4),
            host_refs_per_turn: max_usize(spec.http_body_max_bytes / (8 * 1024), 1),
            max_attrs_per_turn: max_usize(spec.source_chars / 512, 2),
            max_attrs_per_message: max_usize(spec.source_chars / 512, 2),
            redaction_items_per_page: max_usize(spec.source_chars / 128, 8),
            derived_refs_per_report: max_usize(spec.records / 512, 4),
            repair_issues_per_report: max_usize(spec.events / 512, 4),
            transcript_inline_text_max_bytes: spec.transcript_inline_text_max_bytes,
            transcript_message_max_bytes: spec.transcript_message_max_bytes,
            transcript_index_max_bytes: spec.transcript_index_max_bytes,
            transcript_index_max_terms: spec.transcript_index_max_terms,
            tool_payload_inline_max_bytes: spec.tool_payload_inline_max_bytes,
            tool_payload_blob_max_bytes: spec.tool_payload_blob_max_bytes,
            max_items_per_append_batch: spec.max_items_per_append_batch,
        },
        visual_perception_budget: spec.visual_perception_budget,
        p0_min_records: 64,
        p0_min_recall_items: 4,
        p0_min_events: 64,
        p0_min_blob_bytes: 64 * 1024,
        p0_min_snapshot_bytes: 64 * 1024,
        p0_min_http_body_bytes: 4 * 1024,
        p0_min_wss_frame_bytes: 4 * 1024,
        p0_min_projection_source_chars: 1024,
        p0_min_projection_render_chars: 512,
        p0_min_maintenance_chars: 512,
        p0_min_maintenance_bytes: 1024,
    }
}

pub(super) const fn max_usize(left: usize, right: usize) -> usize {
    if left >= right {
        left
    } else {
        right
    }
}
