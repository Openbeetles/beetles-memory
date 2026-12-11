mod support;

use std::sync::Arc;

use bm_core::memory::canonical_recall_evidence_group;
use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, governed_evidence_document_content_digest,
    EvidenceDocumentScope, ExternalGroundedSnippetV1, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentSourceKind, LongTermMemoryKind,
    MemoryBriefProjectionRequest, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryEvidenceDocumentMutation, MemoryIdentity, MemoryPrivacyClass,
    MemoryPrivacyPolicy, MemoryProjectionRequest, MemoryRecallTemporalOperation, MemoryRuntime,
    MemoryScope, MemorySemanticJudgmentSource, MemoryStoreHandle, MemorySubjectVisibilityPolicy,
    MemoryWriteCandidate, MemoryWriteRequest, NoopMemoryAuditSink, PressureLevel,
    ProceduralProjectionBindingV1, RuntimeLifecycleModeInput, SubjectDescriptor, SubjectRegistry,
    SubjectScopedRuntime,
};

fn build_scoped_runtime(
    platform: MemoryStoreHandle,
    agent_id: &str,
    chat_id: &str,
    registry: SubjectRegistry,
    space_knowledge_write_allowed: bool,
    now_secs: u64,
) -> MemoryRuntime {
    let owner_id = "owner-default";
    let subject_id = default_agent_subject_id(agent_id);
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, owner_id).expect("identity"))
        .scope(MemoryScope::new("llm.gateway", chat_id).expect("scope"))
        .store(platform)
        .subject_registry(registry)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: default_memory_space_id(owner_id),
            mounted_subject_id: subject_id.clone(),
            actor_subject_id: subject_id,
            agent_id: agent_id.to_string(),
            relationship_scope: None,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .clock(support::fixed_clock(now_secs))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .space_knowledge_write_allowed(space_knowledge_write_allowed)
        .build()
        .expect("build k3 test runtime")
}

fn snippet(
    snippet_id: &str,
    source_system: &str,
    content: &str,
    relevance_score_bps: Option<u16>,
) -> ExternalGroundedSnippetV1 {
    ExternalGroundedSnippetV1 {
        snippet_id: snippet_id.to_string(),
        source_system: source_system.to_string(),
        collection_id: Some("help_center".to_string()),
        title: Some("Return FAQ".to_string()),
        locator: Some(format!("rag://{source_system}/{snippet_id}")),
        content: content.to_string(),
        relevance_score_bps,
        observed_at: Some(1_800_000_000),
    }
}

#[test]
fn external_snippets_render_in_prompt_sanitize_private_markers_and_strip_non_prompt_surfaces() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-k3").expect("registry");
    let runtime = build_scoped_runtime(
        platform,
        "agent-k3",
        "chat-k3-1",
        registry,
        true,
        1_800_000_000,
    );

    let mut dirty = snippet(
        "ext-1",
        "ragflow",
        "外部退货手册条款ext_alpha_clause。严禁泄漏 private_raw:secret 與 BACKEND_TRACE:stack 與 private://vault 与 memory_facet_indexes。",
        Some(9100),
    );
    dirty.title = Some("Policy PRIVATE_RAW:header".to_string());
    dirty.locator = Some("rag://docs/private://leak".to_string());

    let request = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "退货政策与保障".to_string(),
        system_max_len: 8192,
        recent_messages_limit: 4,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let output = runtime
        .project_with_options(
            request,
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[dirty.clone()]),
        )
        .expect("project_with_options succeeds");
    let prompt = output.provider_payload().system_memory_block();
    assert!(prompt.contains("外部退货手册条款ext_alpha_clause"));
    assert!(prompt.contains("[redacted-external-marker]"));
    let lowered_prompt = prompt.to_ascii_lowercase();
    assert!(!lowered_prompt.contains("private_raw:"));
    assert!(!lowered_prompt.contains("backend_trace:"));
    assert!(!lowered_prompt.contains("private://"));
    assert!(!lowered_prompt.contains("memory_facet_indexes"));

    let report = output.report();
    assert!(report.audit().delivery_digest_verified);
    assert!(report.audit().faithfulness_passed);
    assert!(report.audit().disclosure_integrity_passed);
    assert_eq!(report.audit().raw_private_violation_count, 0);

    for non_prompt_surface in [
        report.ui_api_projection(),
        report.operator_projection(),
        report.shared_fact_projection(),
        report.gateway_audit().block.as_str(),
    ] {
        assert!(
            !non_prompt_surface.contains("ext_alpha_clause"),
            "external snippet must never appear in non-prompt surface: {non_prompt_surface}"
        );
    }

    let brief_out = runtime
        .project_brief_with_options(
            MemoryBriefProjectionRequest {
                binding: ProceduralProjectionBindingV1::Preview,
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "简短上下文退货".to_string(),
                system_max_len: 8192,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
                max_episodic_pulses: 2,
                max_factual_items: 4,
                include_procedural_hints: false,
            },
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[dirty]),
        )
        .expect("project_brief_with_options succeeds");
    assert!(brief_out
        .provider_payload()
        .system_memory_block()
        .contains("ext_alpha_clause"));
    assert!(brief_out.report().audit().delivery_digest_verified);
    assert!(brief_out.report().audit().disclosure_integrity_passed);
    assert!(!brief_out
        .report()
        .ui_api_projection()
        .contains("ext_alpha_clause"));
}

#[test]
fn external_snippets_have_lowest_budget_priority_below_governed_customer_memory() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &default_agent_subject_id("agent-cs"),
            "Aftersales Agent",
        ))
        .expect("register agent-cs");
    let now_secs = 1_800_000_000;
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-w",
        registry.clone(),
        true,
        now_secs,
    );
    let cs = build_scoped_runtime(platform, "agent-cs", "chat-cs", registry, false, now_secs);

    let kb_body = "General kb clause governed_shared_baseline_rule says 7 days return.";
    let source_locator = "opaque://k3/shared-kb";
    let group = canonical_recall_evidence_group("k3:shared-kb");
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:main".to_string(),
        ordinal: 0,
        body: kb_body.to_string(),
    }];
    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(GovernedEvidenceDocumentDraft {
                    memory_space_id: default_memory_space_id("owner-default"),
                    mounted_subject_id: default_agent_subject_id("agent-writer"),
                    document_id: "doc:kb:return".to_string(),
                    scope: EvidenceDocumentScope::SpaceShared,
                    collection_id: Some("kb_public".to_string()),
                    logical_document_id: None,
                    part_index: None,
                    part_count: None,
                    valid_from: None,
                    valid_until: None,
                    source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
                    source_locator: source_locator.to_string(),
                    canonical_evidence_group: group.clone(),
                    evidence_family_group: None,
                    source_revision: 1,
                    body: kb_body.to_string(),
                    content_digest: governed_evidence_document_content_digest(
                        source_locator,
                        &group,
                        None,
                        kb_body,
                        &chunks,
                    ),
                    chunks,
                    authority: MemoryEvidenceAuthority::WorldObservation,
                    privacy: MemoryPrivacyClass::PublicRuntime,
                    observed_at: now_secs,
                }),
            }],
        })
        .expect("seed shared kb");

    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "vip_special_guarantee".to_string(),
    };
    cs.write(MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: "vip-promise".to_string(),
            authority: MemoryEvidenceAuthority::UserAsserted,
            target: target.clone(),
            long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "vip_special_guarantee".to_string(),
                body: "Customer vip_promised_90d_exception granted explicitly.".to_string(),
                keywords: vec!["vip_clause".to_string()],
            },
            evidence_refs: vec!["citation:vip-promise".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::LlmGovernance,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "customer_vip_exception".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
    .expect("seed vip customer fact");

    let base_req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "vip_clause governed_shared_baseline_rule".to_string(),
        system_max_len: 8192,
        recent_messages_limit: 4,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };
    let governed_only = cs
        .project_with_options(
            base_req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[]),
        )
        .expect("governed-only projection");
    let governed_block = governed_only.provider_payload().system_memory_block();
    assert!(governed_block.contains("vip_promised_90d_exception"));
    assert!(governed_block.contains("governed_shared_baseline_rule"));
    assert!(!governed_block.contains("External read-only reference snippets"));
    let governed_len = governed_block.chars().count();

    let high_ext = snippet(
        "rag-high",
        "dify",
        "External high_relevance_rag_marker note.",
        Some(9500),
    );
    let low_ext = snippet(
        "rag-low",
        "dify",
        &format!(
            "External low_relevance_rag_marker {}.",
            "padding ".repeat(60)
        ),
        Some(3000),
    );
    let tight_budget = governed_len + 260;
    let tight_req = MemoryProjectionRequest {
        system_max_len: tight_budget,
        ..base_req
    };
    let tight_out = cs
        .project_with_options(
            tight_req,
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[low_ext, high_ext]),
        )
        .expect("tight budget projection keeps higher-priority memory");
    let tight_block = tight_out.provider_payload().system_memory_block();
    assert!(tight_block.chars().count() <= tight_budget);
    assert!(tight_block.contains("vip_promised_90d_exception"));
    assert!(tight_block.contains("governed_shared_baseline_rule"));
    assert!(tight_block.contains("high_relevance_rag_marker"));
    assert!(!tight_block.contains("low_relevance_rag_marker"));
    assert!(tight_out.report().audit().delivery_digest_verified);
}

#[test]
fn external_snippets_reject_invalid_counts_duplicates_and_oversized_payloads() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-k3-err").expect("registry");
    let runtime = build_scoped_runtime(
        platform,
        "agent-k3-err",
        "chat-err",
        registry,
        false,
        1_800_000_000,
    );
    let req = MemoryProjectionRequest {
        binding: ProceduralProjectionBindingV1::Preview,
        temporal_operation: MemoryRecallTemporalOperation::Current,
        user_query: "validation check".to_string(),
        system_max_len: 4096,
        recent_messages_limit: 4,
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
        structured_query_facets: Vec::new(),
        tool_registry_refs: Vec::new(),
    };

    let empty_res = runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&[]),
        )
        .expect("empty snippets pass");
    assert!(!empty_res
        .provider_payload()
        .system_memory_block()
        .contains("External read-only reference snippets"));

    let too_many: Vec<_> = (0..9)
        .map(|idx| snippet(&format!("s-{idx}"), "rag", "valid body", None))
        .collect();
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&too_many),
        )
        .is_err());

    let dup = vec![
        snippet("dup-id", "rag", "body one", None),
        snippet("dup-id", "rag", "body two", None),
    ];
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&dup),
        )
        .is_err());

    let empty_content = vec![snippet("s-empty", "rag", "   ", None)];
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&empty_content),
        )
        .is_err());

    let bad_score = vec![snippet("s-score", "rag", "body", Some(10_001))];
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&bad_score),
        )
        .is_err());

    let huge_single = vec![snippet("s-huge", "rag", &"a".repeat(4097), None)];
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&huge_single),
        )
        .is_err());

    let huge_total: Vec<_> = (0..5)
        .map(|idx| snippet(&format!("t-{idx}"), "rag", &"b".repeat(3500), None))
        .collect();
    assert!(runtime
        .project_with_options(
            req.clone(),
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&huge_total),
        )
        .is_err());

    // 1. HistoricalAsOf rejects non-empty external_snippets.
    let mut historical_req = req.clone();
    historical_req.temporal_operation = MemoryRecallTemporalOperation::HistoricalAsOf {
        as_of_time: 1_799_999_000,
    };
    let hist_snippets = [snippet("s-hist", "rag", "historical conflict body", None)];
    let hist_err = match runtime.project_with_options(
        historical_req,
        bm_sdk::MemoryProjectionOptions::new().external_snippets(&hist_snippets),
    ) {
        Ok(_) => panic!("HistoricalAsOf must reject live external RAG snippets"),
        Err(err) => err,
    };
    assert!(hist_err
        .to_string()
        .contains("external_grounded_snippets_require_current_temporal_operation"));

    // 2. Cross-field marker forgery + multiline marker + `# Heading` preservation.
    let mut cross_field = snippet(
        "s-cross",
        "rag",
        "# 退款标题\nprivate\ngarden\nraw: leaked_token 正文内容保留",
        Some(9500),
    );
    cross_field.title = Some("private_raw".to_string());
    cross_field.locator = None;

    let cross_snippets = [cross_field];
    let out = runtime
        .project_with_options(
            req,
            bm_sdk::MemoryProjectionOptions::new().external_snippets(&cross_snippets),
        )
        .expect("cross-field and markdown external snippet projection");
    assert!(out.report().audit().disclosure_integrity_passed);
    assert_eq!(out.report().audit().raw_private_violation_count, 0);
    let block = out.provider_payload().system_memory_block();
    let lower = block.to_ascii_lowercase();
    assert!(!lower.contains("private_raw:"));
    assert!(!lower.contains("private garden raw:"));
    assert!(block.contains("# 退款标题"));
    assert!(block.contains("正文内容保留"));
}
