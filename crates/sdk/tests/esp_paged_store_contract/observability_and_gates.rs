use super::*;
use bm_core::memory::{
    EvidenceDocumentScope, ExternalGroundedSnippetV1, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, MemoryCandidateContent,
    MemoryCandidateTarget, MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryWriteCandidate,
    ProceduralProjectionBindingV1, QueryFacetInput, ReadTranscriptBlobQuery, TranscriptBlobSlot,
    TranscriptReplayView,
};
use bm_core::{CapabilityUnavailableReason, ErrorClass};
use bm_sdk::{
    MemoryAuditEvent, MemoryAuditSink, MemoryEvidenceDependentReconcileRequest,
    MemoryEvidenceDocumentListRequest, MemoryEvidenceDocumentMutation,
    MemoryEvidenceDocumentReadRequest, MemoryGraphInspectView,
    MemoryGraphIntegrityMaintenanceRequest, MemoryGraphListFilter, MemoryGraphListRequest,
    MemoryInspectionRequest, MemoryLogicalEvidenceDocumentReplaceRequest, MemoryPrivacyPolicy,
    MemoryProjectionOptions, MemoryProjectionRequest, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemoryRecoverRequest, MemoryWriteRequest,
    TemporalMemoryGraphWriteRequest,
};
use std::sync::Mutex;

#[derive(Default)]
struct RecordingAuditSink(Mutex<Vec<MemoryAuditEvent>>);
impl RecordingAuditSink {
    fn take(&self) -> Vec<MemoryAuditEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
impl MemoryAuditSink for RecordingAuditSink {
    fn record(&self, event: MemoryAuditEvent) {
        self.0.lock().unwrap().push(event);
    }
}

fn mount_with_policy(
    store: MemoryStoreHandle,
    clock: Arc<TestClock>,
    privacy: MemoryPrivacyPolicy,
    audit: Arc<RecordingAuditSink>,
) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-obs", "owner-obs").unwrap())
        .subject_id("subject-obs")
        .scope(MemoryScope::new("chat", "obs-room").unwrap())
        .store(store)
        .clock(clock)
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(privacy)
        .audit_sink(audit)
        .build()
        .unwrap()
}

fn assert_forbidden_no_false_allow(
    sink: &RecordingAuditSink,
    err: Error,
    expected_stage: &str,
    label: &str,
) {
    assert_eq!(err.stage(), expected_stage, "{label}: {err:?}");
    assert_eq!(
        err.class(),
        Some(ErrorClass::CapabilityUnavailable),
        "{label}: {err:?}"
    );
    assert!(
        matches!(
            err,
            Error::CapabilityUnavailable {
                reason: CapabilityUnavailableReason::ForbiddenByProfile,
                ..
            }
        ),
        "{label}: {err:?}"
    );
    let events = sink.take();
    assert!(
        events.iter().all(|e| !e.allowed),
        "{label}: must emit ZERO allowed=true audit events, got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| !e.allowed && e.reason == "forbidden_by_profile"),
        "{label}: must emit at least one forbidden_by_profile audit event, got {events:?}"
    );
}

#[test]
fn esp_unsupported_planes_return_capability_unavailable_with_zero_false_allowed_audit() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_010_000)));
    let sink = Arc::new(RecordingAuditSink::default());
    let store = handle(flash, fw).unwrap();
    let rt = mount_with_policy(
        store.clone(),
        clock,
        MemoryPrivacyPolicy::standard_private_boundary(),
        sink.clone(),
    );
    let _ = sink.take();

    // 1. Recall HistoricalAsOf & structured_query_facets
    let err = rt
        .recall(MemoryRecallRequest {
            query: "test".into(),
            limit: 4,
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: 1_800_000_000,
            },
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "governed_historical_recall", "recall_as_of");

    let err = rt
        .recall(MemoryRecallRequest {
            query: "test".into(),
            limit: 4,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Keyword("sensor".into())],
            tool_registry_refs: Vec::new(),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "memory_facet_query", "recall_facets");

    // 2. Project external_grounded_snippets & HistoricalAsOf
    let snippets = [ExternalGroundedSnippetV1 {
        snippet_id: "rag-1".into(),
        source_system: "ext".into(),
        collection_id: None,
        title: Some("doc".into()),
        locator: None,
        content: "content".into(),
        relevance_score_bps: None,
        observed_at: None,
    }];
    let proj_req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "test".into(),
        system_max_len: 1024,
        recent_messages_limit: 0,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let err = rt
        .project_with_options(
            proj_req.clone(),
            MemoryProjectionOptions::new().external_snippets(&snippets),
        )
        .err()
        .unwrap();
    assert_forbidden_no_false_allow(&sink, err, "external_grounded_snippets", "project_snippets");

    let err = rt
        .project_safe_with_options(
            proj_req.clone(),
            MemoryProjectionOptions::new().external_snippets(&snippets),
        )
        .err()
        .unwrap();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "external_grounded_snippets",
        "project_safe_snippets",
    );

    let mut hist_proj = proj_req;
    hist_proj.temporal_operation = MemoryRecallTemporalOperation::HistoricalAsOf {
        as_of_time: 1_800_000_000,
    };
    let err = rt.project(hist_proj).err().unwrap();
    assert_forbidden_no_false_allow(&sink, err, "governed_historical_recall", "project_as_of");

    // 3. Write GovernedEvidenceDocuments & governed_evidence_refs
    let ev_owner = GovernedOwnerRevisionRef {
        owner_ref: GovernedMemoryOwnerRef {
            owner_plane: GovernedMemoryOwnerPlane::EvidenceDocument,
            owner_id: "ev-1".into(),
        },
        owner_revision: 1,
    };
    let err = rt
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Delete {
                owner: ev_owner.clone(),
                scope: EvidenceDocumentScope::default(),
            }],
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "evidence_document_write", "write_ev_doc");

    let cand = MemoryWriteCandidate {
        candidate_id: "c-ev".into(),
        authority: MemoryEvidenceAuthority::UserAsserted,
        target: MemoryCandidateTarget::LongTermMemory {
            kind: bm_core::memory::LongTermMemoryKind::Fact,
            topic: "t".into(),
        },
        long_term_subject_visibility: None,
        privacy: MemoryPrivacyClass::PublicRuntime,
        content: MemoryCandidateContent::Text {
            topic: "t".into(),
            body: "b".into(),
            keywords: Vec::new(),
        },
        evidence_refs: Vec::new(),
        canonical_entities: Vec::new(),
        semantic_judgment: None,
        governed_evidence_refs: vec![ev_owner],
    };
    let err = rt
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![cand],
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "long_term_governed_evidence",
        "write_ltm_ev_refs",
    );

    // 4. 6 Evidence / Graph endpoints + read_transcript_blob + erasure
    let space_id = rt.memory_space_id().to_owned();
    let err = rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: space_id.clone(),
            document_ids: vec!["doc-1".into()],
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "evidence_document_inspect", "read_ev");

    let err = rt
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: space_id.clone(),
            scope: None,
            collection_id: None,
            logical_document_id: None,
            include_expired: false,
            cursor: None,
            limit: 8,
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "evidence_document_list", "list_ev");

    let err = rt
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id,
            scope: EvidenceDocumentScope::default(),
            collection_id: None,
            logical_document_id: "doc-1".into(),
            parts: Vec::new(),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "evidence_document_replace_logical",
        "replace_ev",
    );

    let err = rt
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 8,
            reason: None,
            dry_run: true,
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "evidence_dependent_reconcile", "reconcile_ev");

    let err = rt
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "upsert".into(),
            nodes: Vec::new(),
            node_owners: Vec::new(),
            edges: Vec::new(),
            backlinks: Vec::new(),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "temporal_memory_graph_write", "write_graph");

    let err = rt
        .run_graph_integrity_maintenance(MemoryGraphIntegrityMaintenanceRequest {
            expected_manifest_generation: 0,
            incident_token: None,
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "maintain_memory_graph", "maintain_graph");

    let err = rt
        .list_memory_graph(MemoryGraphListRequest {
            filter: MemoryGraphListFilter::default(),
            view: MemoryGraphInspectView::HostUi,
            limit: 8,
            cursor: None,
        })
        .unwrap_err();
    assert_eq!(err.class(), Some(ErrorClass::CapabilityUnavailable));
    assert!(sink.take().iter().all(|e| !e.allowed));

    let err = rt
        .read_transcript_blob(&ReadTranscriptBlobQuery {
            key: ConversationKey::new(rt.memory_space_id(), "chat", "obs-room").unwrap(),
            turn_id: "t1".into(),
            item_id: "i1".into(),
            slot: TranscriptBlobSlot::TextBody,
            blob_key: "b1".into(),
            view: TranscriptReplayView::ModelContext,
            offset: 0,
            max_bytes: Some(128),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "read_transcript_blob", "read_blob");

    let err = rt.continuity_capsule_set_digest().unwrap_err();
    assert_forbidden_no_false_allow(&sink, err, "subject_erasure", "erasure_digest");
}

#[test]
fn esp_project_recall_inspect_and_recover_report_real_privacy_budget_and_health() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    fw.psram.store(8 * 1024 * 1024, SeqCst);
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_020_000)));
    let sink = Arc::new(RecordingAuditSink::default());
    let store = handle(flash, fw).unwrap();

    let rt_strict = mount_with_policy(
        store.clone(),
        clock.clone(),
        MemoryPrivacyPolicy::standard_private_boundary(),
        sink.clone(),
    );
    let mut allow_priv = MemoryPrivacyPolicy::standard_private_boundary();
    allow_priv.private_plane_projection_allowed = true;
    let rt_priv = mount_with_policy(store, clock, allow_priv, sink);

    // Seed one visible LTM fact.
    rt_strict
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "c-obs-1".into(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: MemoryCandidateTarget::LongTermMemory {
                    kind: bm_core::memory::LongTermMemoryKind::Fact,
                    topic: "sensor".into(),
                },
                long_term_subject_visibility: None,
                privacy: MemoryPrivacyClass::PublicRuntime,
                content: MemoryCandidateContent::Text {
                    topic: "sensor".into(),
                    body: "kitchen temp sensor is calibrated".into(),
                    keywords: vec!["sensor".into()],
                },
                evidence_refs: Vec::new(),
                canonical_entities: Vec::new(),
                semantic_judgment: None,
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();

    // Empty query projection with standard_private_boundary() reports real privacy/budget/redaction.
    let req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "sensor".into(),
        system_max_len: 16_384,
        recent_messages_limit: 0,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let out_strict = rt_strict.project(req.clone()).unwrap();
    let out_priv = rt_priv.project(req).unwrap();
    let budget = rt_strict.runtime_budget();
    assert!(!out_strict.report().audit().runtime_private_context_allowed);
    assert_eq!(
        out_strict.report().audit().private_gate_reason,
        "privacy_policy_denied"
    );
    assert!(out_priv.report().audit().runtime_private_context_allowed);
    assert_eq!(
        out_priv.report().audit().private_gate_reason,
        "runtime_private_context_allowed_foreground_disclosure_requires_protocol"
    );
    assert_ne!(
        out_strict
            .report()
            .governed_public_report()
            .authority()
            .authority_ref(),
        out_priv
            .report()
            .governed_public_report()
            .authority()
            .authority_ref()
    );
    assert_eq!(
        out_strict.report().audit().source_budget_chars,
        budget.projection_source_budget.context_assembly_max_chars
    );
    assert_eq!(
        out_strict.report().audit().render_budget_chars,
        budget.projection_render_chars_for_request(16_384, None)
    );
    assert!(out_strict.report().audit().budget_decision_count >= 2);
    assert!(out_strict.report().audit().privacy_decision_count >= 1);
    assert!(out_strict
        .report()
        .governed_public_report()
        .validate_contract()
        .is_empty());

    // Recall delivery ceilings come from runtime budget, not hardcoded 16/16/2048.
    let rec = rt_strict
        .recall(MemoryRecallRequest {
            query: "sensor".into(),
            limit: 16,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        rec.delivery_report.profile_selected_ceiling,
        budget.recall_delivery_budget.max_selected_candidates
    );
    assert_eq!(
        rec.delivery_report.loss_ledger_entry_ceiling,
        budget.recall_delivery_budget.max_loss_ledger_entries
    );
    assert_eq!(
        rec.delivery_report.render_budget_chars,
        budget
            .recall_delivery_budget
            .max_capsule_chars
            .min(budget.projection_render_budget.system_block_max_chars)
            .max(1)
    );
    assert_eq!(
        rec.delivery_report.rendered_capsules[0].redaction_state,
        MemoryPrivacyClass::PublicRuntime.label()
    );
    assert!(rec.governed_public_report().validate_contract().is_empty());

    // inspect() & recover() report real health, counts, and surface (never "compact_esp_healthy").
    let inspected = rt_strict
        .inspect(MemoryInspectionRequest {
            query: "sensor".into(),
            system_max_len: 4096,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(!inspected.hygiene.summary.contains("compact_esp_healthy"));
    assert_eq!(
        inspected
            .operator_action_report
            .surface
            .inspect
            .memory_system_kind,
        "esp_compact"
    );
    assert_eq!(
        inspected
            .operator_action_report
            .surface
            .inspect
            .long_term_count,
        1
    );
    let recovered = rt_strict
        .recover(MemoryRecoverRequest {
            trigger: bm_core::runtime::RuntimeLifecycleTrigger::SdkCall,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert_eq!(recovered.report.status_before.subject_id, "subject-obs");
    assert_eq!(recovered.report.status_before.key_memory_count, 1);
    assert!(recovered.report.status_before.minimum_viable);
    assert!(recovered.report.status_before.self_authored_core.readable);
    assert_eq!(
        rec.privacy_report.passed,
        rec.privacy_report.private_raw_candidate_count == 0
            && rec.privacy_report.failures.is_empty()
    );
}

#[test]
fn esp_red_team_gates_block_project_facets_bulk_forget_and_selector_mismatch_without_false_allow() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_030_000)));
    let sink = Arc::new(RecordingAuditSink::default());
    let store = handle(flash, fw).unwrap();
    let rt = mount_with_policy(
        store.clone(),
        clock.clone(),
        MemoryPrivacyPolicy::standard_private_boundary(),
        sink.clone(),
    );
    let _ = sink.take();

    // 1. project / project_brief / project_safe reject non-empty structured_query_facets.
    let facet_req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "sensor".into(),
        system_max_len: 1024,
        recent_messages_limit: 0,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: vec![QueryFacetInput::Keyword("sensor".into())],
        tool_registry_refs: Vec::new(),
    };
    let err = rt.project(facet_req.clone()).err().unwrap();
    assert_forbidden_no_false_allow(&sink, err, "memory_facet_query", "project_facets");
    let err = rt.project_safe(facet_req).err().unwrap();
    assert_forbidden_no_false_allow(&sink, err, "memory_facet_query", "project_safe_facets");

    let brief_facet = bm_sdk::MemoryBriefProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "sensor".into(),
        system_max_len: 1024,
        max_episodic_pulses: 2,
        max_factual_items: 2,
        include_procedural_hints: false,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: vec![QueryFacetInput::Keyword("sensor".into())],
        tool_registry_refs: Vec::new(),
    };
    let err = rt.project_brief(brief_facet).err().unwrap();
    assert_forbidden_no_false_allow(&sink, err, "memory_facet_query", "project_brief_facets");

    // 2. HistoricalAsOf with explicit Current soul selector still yields ForbiddenByProfile (not InvalidInput).
    let hist_req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
            as_of_time: 1_800_000_000,
        },
        user_query: "sensor".into(),
        system_max_len: 1024,
        recent_messages_limit: 0,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let err = rt
        .project_with_options(
            hist_req,
            MemoryProjectionOptions::new()
                .subject_soul_selector(Some(bm_core::memory::SubjectSoulReadSelectorV1::Current)),
        )
        .err()
        .unwrap();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "governed_historical_recall",
        "project_hist_with_current_soul_selector",
    );

    // 3. ForgetByQuery rejects with ForbiddenByProfile + zero allowed=true even when mutation disabled or dry_run.
    let mut disabled_policy = MemoryCapabilityPolicy::strict_profile();
    disabled_policy.long_term_control_mutation_enabled = false;
    disabled_policy.recall_enabled = false;
    let rt_disabled = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-obs", "owner-obs").unwrap())
        .subject_id("subject-obs")
        .scope(MemoryScope::new("chat", "obs-room").unwrap())
        .store(store)
        .clock(Arc::new(TestClock(AtomicU64::new(0))))
        .capability_policy(disabled_policy)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(sink.clone())
        .build()
        .unwrap();
    let _ = sink.take();
    // 3a. B-P1-1: recall with structured_query_facets rejects BEFORE sharing::recall::select (even when clock == 0 & recall disabled).
    let err = rt_disabled
        .recall(MemoryRecallRequest {
            query: "sensor".into(),
            limit: 4,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Keyword("sensor".into())],
            tool_registry_refs: Vec::new(),
        })
        .unwrap_err();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "memory_facet_query",
        "recall_facets_before_share",
    );

    let forget_req = bm_sdk::MemoryLongTermMutationRequest {
        operation: bm_core::memory::MemoryLongTermMutation::ForgetByQuery {
            selector: bm_core::memory::MemoryLongTermSelector {
                query: bm_core::memory::LongTermMemoryQuery::default(),
                evidence_ref: None,
            },
            confirmation_token: None,
        },
        reason: "test".into(),
        dry_run: true,
        mode_input: RuntimeLifecycleModeInput::default(),
    };
    let err = rt
        .mutate_long_term_memory(forget_req.clone())
        .err()
        .unwrap();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "memory_capability_gate",
        "mutate_forget_by_query",
    );
    let err = rt_disabled
        .mutate_long_term_memory_operation("op-forget-1", forget_req)
        .err()
        .unwrap();
    assert_forbidden_no_false_allow(
        &sink,
        err,
        "memory_capability_gate",
        "mutate_op_forget_by_query_disabled_policy",
    );
}

#[test]
fn esp_inspect_and_recover_do_not_report_archived_reset_or_deleted_soul_as_active() {
    use bm_core::memory::{
        HumanSoulLifecycleConfirmationV1, SubjectSoulExpectedStateV1,
        SubjectSoulFoundingCharterSeedV1, SubjectSoulLifecycleActionV1,
        SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleMutationRequestV1,
        SubjectSoulLifecycleStateV1, SubjectSoulProvisionIntentV1, SubjectSoulReadOutcomeV1,
        SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
        SubjectSoulTerminalActionV1,
    };

    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    fw.psram.store(8 * 1024 * 1024, SeqCst);
    let clock = Arc::new(TestClock(AtomicU64::new(1_800_030_000)));
    let sink = Arc::new(RecordingAuditSink::default());
    let store = handle(flash, fw).unwrap();
    let owner = "owner-obs";
    let rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-obs", owner).unwrap())
        .scope(MemoryScope::new("chat", "obs-room").unwrap())
        .store(store)
        .clock(clock.clone())
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(sink)
        .build()
        .unwrap();
    let target = rt.scoped_runtime().mounted_subject_id.clone();

    let charter = SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some("steady embedded companion".into()),
        character_tendencies: vec!["clear".into()],
        priority_constitution: vec!["truth first".into()],
        non_negotiables: vec!["never fabricate telemetry".into()],
        ..Default::default()
    }
    .canonicalize()
    .unwrap();
    let seeded = rt
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-esp-soul-seed".into(),
            human_actor_subject_id: bm_sdk::primary_human_subject_id(owner),
            charter: Box::new(charter),
            source_asserted_at: Some(1_800_030_000),
        })
        .unwrap();
    let active_rev = seeded.revision.expect("active soul revision");
    let inspect_req = || MemoryInspectionRequest {
        query: "sensor".into(),
        system_max_len: 4096,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    };
    let recover_req = || MemoryRecoverRequest {
        trigger: bm_core::runtime::RuntimeLifecycleTrigger::SdkCall,
        mode_input: RuntimeLifecycleModeInput::default(),
    };

    let inspect_active = rt.inspect(inspect_req()).unwrap();
    assert_eq!(
        inspect_active
            .operator_action_report
            .surface
            .soul_governance_view
            .board_revision,
        active_rev
    );
    assert!(
        inspect_active
            .operator_action_report
            .surface
            .inspect
            .subject_shell_grounded
    );
    let rec_active = rt.recover(recover_req()).unwrap();
    assert!(rec_active.report.status_before.self_authored_core.present);
    assert!(rec_active
        .report
        .status_before
        .self_authored_core
        .updated_at
        .is_some());

    let exact_expected = || {
        let SubjectSoulReadOutcomeV1::Verified { view } = rt
            .read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: target.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            })
            .unwrap()
        else {
            panic!("expected verified soul state");
        };
        SubjectSoulExpectedStateV1::Exact {
            generation: view.generation,
            revision: view.revision,
            lifecycle_state: view.state,
            head_digest: view.head_digest,
            manifest_digest: view.manifest_digest,
        }
    };

    // Archive -> must NOT report active or grounded in inspect()/recover().
    clock.0.fetch_add(10, SeqCst);
    let archived = rt
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-esp-soul-archive".into(),
            target_subject_id: target.clone(),
            expected_state: exact_expected(),
            authority: SubjectSoulLifecycleAuthorityV1::Maintenance {
                system_actor_subject_id: bm_sdk::system_governor_subject_id(owner),
            },
            action: SubjectSoulLifecycleActionV1::Archive,
        })
        .unwrap();
    assert_eq!(archived.state_after, SubjectSoulLifecycleStateV1::Archived);
    let inspect_arch = rt.inspect(inspect_req()).unwrap();
    assert_eq!(
        inspect_arch
            .operator_action_report
            .surface
            .soul_governance_view
            .board_revision,
        0
    );
    assert!(
        !inspect_arch
            .operator_action_report
            .surface
            .inspect
            .subject_shell_grounded
    );
    let rec_arch = rt.recover(recover_req()).unwrap();
    assert!(!rec_arch.report.status_before.self_authored_core.present);
    assert_eq!(
        rec_arch.report.status_before.self_authored_core.updated_at,
        None
    );

    // Reset -> must NOT report grounded or stale updated_at in inspect()/recover().
    clock.0.fetch_add(10, SeqCst);
    let reset = rt
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-esp-soul-reset".into(),
            target_subject_id: target.clone(),
            expected_state: exact_expected(),
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: bm_sdk::system_governor_subject_id(owner),
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: bm_sdk::primary_human_subject_id(owner),
                    target_subject_id: target.clone(),
                    expected_generation: archived.generation,
                    action: SubjectSoulTerminalActionV1::Reset,
                    reason_code: "esp_reset_check".into(),
                    confirmed_at: clock.0.load(SeqCst),
                    evidence_digest: "a".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Reset {
                reason_code: "esp_reset_check".into(),
            },
        })
        .unwrap();
    assert_eq!(reset.state_after, SubjectSoulLifecycleStateV1::Unseeded);
    let inspect_reset = rt.inspect(inspect_req()).unwrap();
    assert!(
        !inspect_reset
            .operator_action_report
            .surface
            .inspect
            .subject_shell_grounded
    );
    let rec_reset = rt.recover(recover_req()).unwrap();
    assert!(!rec_reset.report.status_before.self_authored_core.present);
    assert_eq!(
        rec_reset.report.status_before.self_authored_core.updated_at,
        None
    );

    // Delete -> terminal, must NOT report present or updated_at.
    clock.0.fetch_add(10, SeqCst);
    let deleted = rt
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-esp-soul-delete".into(),
            target_subject_id: target.clone(),
            expected_state: exact_expected(),
            authority: SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id: bm_sdk::system_governor_subject_id(owner),
                human_confirmation: HumanSoulLifecycleConfirmationV1 {
                    human_subject_id: bm_sdk::primary_human_subject_id(owner),
                    target_subject_id: target,
                    expected_generation: reset.generation,
                    action: SubjectSoulTerminalActionV1::Delete,
                    reason_code: "esp_delete_check".into(),
                    confirmed_at: clock.0.load(SeqCst),
                    evidence_digest: "b".repeat(64),
                },
            },
            action: SubjectSoulLifecycleActionV1::Delete {
                reason_code: "esp_delete_check".into(),
            },
        })
        .unwrap();
    assert_eq!(deleted.state_after, SubjectSoulLifecycleStateV1::Deleted);
    let rec_del = rt.recover(recover_req()).unwrap();
    assert!(!rec_del.report.status_before.self_authored_core.present);
    assert_eq!(
        rec_del.report.status_before.self_authored_core.updated_at,
        None
    );
}
