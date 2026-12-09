mod support;

use std::sync::Arc;

use bm_core::memory::canonical_recall_evidence_group;
use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, governed_evidence_document_content_digest,
    EvidenceDocumentScope, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    MemoryArchiveScope, MemoryCapabilityPolicy, MemoryEvidenceAuthority,
    MemoryEvidenceDocumentMutation, MemoryEvidenceDocumentReadRequest, MemoryIdentity,
    MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope, MemorySpaceExportRequest,
    MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy, MemoryStoreHandle,
    MemoryWriteRequest, NoopMemoryAuditSink, PressureLevel, ProceduralProjectionBindingV1,
    ProfileId, RuntimeLifecycleModeInput, SubjectDescriptor, SubjectRegistry, SubjectScopedRuntime,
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
        .expect("build k1 test runtime")
}

fn make_draft(
    mounted_subject_id: &str,
    document_id: &str,
    scope: EvidenceDocumentScope,
    privacy: MemoryPrivacyClass,
    source_revision: u64,
    collection_id: Option<&str>,
    valid_from: Option<u64>,
    valid_until: Option<u64>,
    body: &str,
) -> Box<GovernedEvidenceDocumentDraft> {
    let source_locator = format!("opaque://k1-contract/{document_id}");
    let canonical_evidence_group =
        canonical_recall_evidence_group(&format!("k1_contract:{document_id}"));
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:main".to_string(),
        ordinal: 0,
        body: body.to_string(),
    }];
    Box::new(GovernedEvidenceDocumentDraft {
        memory_space_id: default_memory_space_id("owner-default"),
        mounted_subject_id: mounted_subject_id.to_string(),
        document_id: document_id.to_string(),
        scope,
        collection_id: collection_id.map(str::to_string),
        logical_document_id: Some(format!("logical:{document_id}")),
        part_index: Some(1),
        part_count: Some(1),
        valid_from,
        valid_until,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: source_locator.clone(),
        canonical_evidence_group: canonical_evidence_group.clone(),
        evidence_family_group: None,
        source_revision,
        body: body.to_string(),
        content_digest: governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            body,
            &chunks,
        ),
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy,
        observed_at: 1_799_999_900 + source_revision,
    })
}

fn owner_ref(document_id: &str) -> GovernedMemoryOwnerRef {
    GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, document_id)
}

#[test]
fn multi_agent_space_shared_recall_write_gating_collision_and_scoped_archive() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    let reader_subject = default_agent_subject_id("agent-reader");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &reader_subject,
            "Support Reader",
        ))
        .expect("register agent-reader");

    let writer_blocked = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-w0",
        registry.clone(),
        false,
        1_800_000_000,
    );
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-w1",
        registry.clone(),
        true,
        1_800_000_000,
    );
    let reader = build_scoped_runtime(
        platform.clone(),
        "agent-reader",
        "chat-r1",
        registry.clone(),
        false,
        1_800_000_000,
    );
    let reader_write_enabled = build_scoped_runtime(
        platform.clone(),
        "agent-reader",
        "chat-r2",
        registry.clone(),
        true,
        1_800_000_000,
    );

    let denied = writer_blocked
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:shared:refund-policy",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("cs_refund"),
                    None,
                    None,
                    "Platinum member free return shipping within 30 days.",
                ),
            }],
        })
        .expect_err("space_shared write without builder gate must fail closed");
    assert!(denied
        .to_string()
        .contains("evidence_document_space_shared_write_forbidden"));

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:shared:refund-policy",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("cs_refund"),
                    None,
                    None,
                    "SpaceShared must require PublicRuntime privacy.",
                ),
            }],
        })
        .expect_err("SpaceShared non-PublicRuntime must fail closed");

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:shared:refund-policy",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("cs_refund"),
                    None,
                    None,
                    "Platinum member free return shipping within 30 days.",
                ),
            }],
        })
        .expect("allowed writer commits SpaceShared document");
    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:writer:private-note",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("writer_notes"),
                    None,
                    None,
                    "Platinum member escalation private draft note.",
                ),
            }],
        })
        .expect("writer commits SubjectPrivate document");

    let collision = reader_write_enabled
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &reader_subject,
                    "doc:writer:private-note",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    None,
                    None,
                    None,
                    "Cross-subject collision attempt.",
                ),
            }],
        })
        .expect_err("cross-subject document_id overwrite must fail closed");
    assert!(collision
        .to_string()
        .contains("evidence_document_owned_by_other_subject"));

    let recall = reader
        .recall(MemoryRecallRequest {
            query: "platinum member free return shipping".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("agent-reader recall sees SpaceShared knowledge");
    assert!(recall.privacy_report.passed);
    let shared_ref = owner_ref("doc:shared:refund-policy");
    let private_ref = owner_ref("doc:writer:private-note");
    assert!(recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == shared_ref));
    assert!(!recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == private_ref));

    let projection = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "platinum member free return shipping".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("agent-reader projection includes SpaceShared");
    assert!(projection
        .provider_payload()
        .system_memory_block()
        .contains("Platinum member free return shipping within 30 days."));
    assert!(projection
        .report()
        .recall_delivery()
        .integrity_failures
        .is_empty());

    let governor_subject = registry
        .system_governor()
        .expect("active system governor")
        .subject_id
        .clone();
    let governor_scope =
        MemoryArchiveScope::subject(default_memory_space_id("owner-default"), governor_subject)
            .expect("governor subject scope");
    reader
        .export_memory_space(MemorySpaceExportRequest {
            scope: governor_scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .expect_err("read-only reader cannot export governor scoped archive");
    let exported = writer
        .export_memory_space(MemorySpaceExportRequest {
            scope: governor_scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .expect("allowed writer exports governor scoped space_shared archive");
    let target_platform = support::empty_store_platform(profile);
    let target_writer = build_scoped_runtime(
        target_platform.clone(),
        "agent-writer",
        "chat-w-target",
        registry.clone(),
        true,
        1_800_000_000,
    );
    target_writer
        .import_memory_space(MemorySpaceImportRequest {
            scope: governor_scope,
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            archive: exported.archive,
        })
        .expect("allowed writer imports governor scoped archive");
    let target_reader = build_scoped_runtime(
        target_platform,
        "agent-reader",
        "chat-r-target",
        registry,
        false,
        1_800_000_000,
    );
    let restored_recall = target_reader
        .recall(MemoryRecallRequest {
            query: "platinum member free return shipping".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("restored reader recalls SpaceShared knowledge");
    assert!(restored_recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == shared_ref));
}

#[test]
fn mixed_english_chinese_over_128_char_query_and_tail_clause_recall() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let runtime =
        support::test_runtime_with_scope(platform, profile, "llm.gateway", "k1-mixed-recall");

    let mut body = "客户服务通用操作指南与日常沟通规范，包含标准礼貌用语、工单流转登记、日常客诉响应时效说明以及常规账户状态核验步骤。"
        .repeat(12);
    body.push_str(
        "特殊售后条款如下：SKU-102退货政策支持48h极速换新，订单金额超过500元免费顺丰上门取件。",
    );

    runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-main"),
                    "doc:cn-mixed:sku102",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("cs_sku"),
                    None,
                    None,
                    &body,
                ),
            }],
        })
        .expect("write long mixed language evidence doc");

    let padding =
        "尊敬的客服系统，麻烦帮我查询一下当前历史工单处理记录与会员等级核验细节，".repeat(4);
    let long_query = format!("{padding}请问SKU-102退货政策和48h极速换新支持哪些条件？");
    assert!(long_query.chars().count() > 128);

    let long_recall = runtime
        .recall(MemoryRecallRequest {
            query: long_query,
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("over-128 char mixed query recall succeeds");
    let expected = owner_ref("doc:cn-mixed:sku102");
    assert!(long_recall.privacy_report.passed);
    assert!(long_recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == expected));

    let compact_recall = runtime
        .recall(MemoryRecallRequest {
            query: "SKU-102退货政策".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("unspaced mixed query recall succeeds");
    assert!(compact_recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == expected));
}

#[test]
fn validity_window_projection_gate_and_metadata_update_never_noops() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let now_secs = 1_800_000_000;
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("llm.gateway", "k1-validity-window").expect("scope"))
        .store(platform.clone())
        .clock(support::fixed_clock(now_secs))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime");
    let runtime_at_expiry = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("llm.gateway", "k1-validity-window").expect("scope"))
        .store(platform)
        .clock(support::fixed_clock(now_secs + 1000))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .expect("runtime at expiry");

    let doc_id = "doc:window:promo-voucher";
    let body = "Promotional voucher rule zaffre applies at checkout.";
    runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-main"),
                    doc_id,
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("promo"),
                    Some(now_secs - 100),
                    Some(now_secs + 1000),
                    body,
                ),
            }],
        })
        .expect("write active windowed doc");

    let project_at = |temporal_operation: MemoryRecallTemporalOperation| {
        runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Preview,
                temporal_operation,
                user_query: "promotional voucher rule zaffre checkout".to_string(),
                system_max_len: 4096,
                recent_messages_limit: 4,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("project temporal window")
    };

    assert!(project_at(MemoryRecallTemporalOperation::Current)
        .provider_payload()
        .system_memory_block()
        .contains(body));
    assert!(!project_at(MemoryRecallTemporalOperation::HistoricalAsOf {
        as_of_time: now_secs - 200,
    })
    .provider_payload()
    .system_memory_block()
    .contains(body));
    assert!(!runtime_at_expiry
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "promotional voucher rule zaffre checkout".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project temporal window at valid_until")
        .provider_payload()
        .system_memory_block()
        .contains(body));

    // Expire immediately by changing only valid_until (body and source_locator unchanged).
    let update = runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-main"),
                    doc_id,
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    2,
                    Some("promo"),
                    Some(now_secs - 100),
                    Some(now_secs),
                    body,
                ),
            }],
        })
        .expect("metadata-only expiration update");
    assert!(update.accepted);
    assert_eq!(update.changed, 1);
    let summary = update.evidence_documents.expect("evidence summary");
    assert_eq!(summary.updated, 1);
    assert_eq!(summary.unchanged, 0);

    assert!(!project_at(MemoryRecallTemporalOperation::Current)
        .provider_payload()
        .system_memory_block()
        .contains(body));
}

#[test]
fn writing_more_than_ten_large_documents_under_2mb_desktop_budget_succeeds() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let runtime =
        support::test_runtime_with_scope(platform, profile, "llm.gateway", "k1-desktop-2mb-budget");
    let filler =
        "Operational handbook archive padding entry for budget verification. ".repeat(2800);
    assert!(filler.len() > 180_000);
    let _profile_ref: ProfileId = profile;

    for idx in 0..12usize {
        let doc_id = format!("doc:large:{idx:02}");
        let body = format!("unique_large_doc_marker_{idx:02} {filler}");
        let source_locator = format!("opaque://k1-contract/{doc_id}");
        let canonical_evidence_group =
            canonical_recall_evidence_group(&format!("k1_contract:{doc_id}"));
        let chunks = vec![GovernedEvidenceDocumentChunk {
            identity: "section:summary".to_string(),
            ordinal: 0,
            body: format!("Summary anchor for unique_large_doc_marker_{idx:02}."),
        }];
        let draft = Box::new(GovernedEvidenceDocumentDraft {
            memory_space_id: default_memory_space_id("owner-default"),
            mounted_subject_id: default_agent_subject_id("agent-main"),
            document_id: doc_id.clone(),
            scope: EvidenceDocumentScope::SubjectPrivate,
            collection_id: Some("large_handbook".to_string()),
            logical_document_id: Some(format!("logical:{doc_id}")),
            part_index: Some(1),
            part_count: Some(1),
            valid_from: None,
            valid_until: None,
            source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
            source_locator: source_locator.clone(),
            canonical_evidence_group: canonical_evidence_group.clone(),
            evidence_family_group: None,
            source_revision: 1,
            body: body.clone(),
            content_digest: governed_evidence_document_content_digest(
                &source_locator,
                &canonical_evidence_group,
                None,
                &body,
                &chunks,
            ),
            chunks,
            authority: MemoryEvidenceAuthority::WorldObservation,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            observed_at: 1_799_999_901,
        });
        let report = runtime
            .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                mutations: vec![MemoryEvidenceDocumentMutation::Upsert { draft }],
            })
            .unwrap_or_else(|err| panic!("write large doc {idx} failed: {err}"));
        assert!(report.accepted);
        let summary = report.evidence_documents.expect("evidence summary");
        assert_eq!(summary.created, 1);
    }

    let read_back = runtime
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            document_ids: vec!["doc:large:11".to_string()],
        })
        .expect("exact read of 12th large document");
    assert_eq!(read_back.documents.len(), 1);
    assert_eq!(read_back.documents[0].owner_ref, owner_ref("doc:large:11"));

    let recall = runtime
        .recall(MemoryRecallRequest {
            query: "unique_large_doc_marker_11".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("recall 12th large document");
    assert!(recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref == owner_ref("doc:large:11")));
}

#[test]
fn subject_private_with_public_runtime_does_not_leak_and_governed_archive_guards_work() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-owner").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &default_agent_subject_id("agent-other"),
            "Other Agent",
        ))
        .expect("register agent-other");
    let now_secs = 1_800_000_000;
    let owner_rt = build_scoped_runtime(
        platform.clone(),
        "agent-owner",
        "chat-priv",
        registry.clone(),
        true,
        now_secs,
    );
    let other_rt = build_scoped_runtime(
        platform,
        "agent-other",
        "chat-other",
        registry,
        true,
        now_secs,
    );

    owner_rt
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-owner"),
                    "doc:priv:labeled-public",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("priv_col"),
                    None,
                    None,
                    "Secret_private_publicruntime_sentinel must stay isolated to agent-owner.",
                ),
            }],
        })
        .expect("seed private doc with PublicRuntime privacy");
    owner_rt
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_draft(
                    &default_agent_subject_id("agent-owner"),
                    "doc:shared:read-by-other",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("shared_col"),
                    None,
                    None,
                    "Shared_publicruntime_visible_sentinel readable by other agents.",
                ),
            }],
        })
        .expect("seed shared doc");

    let other_list = other_rt
        .list_evidence_documents(bm_sdk::MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: None,
            collection_id: None,
            logical_document_id: None,
            include_expired: true,
            cursor: None,
            limit: 16,
        })
        .expect("list for other agent");
    assert!(!other_list
        .documents
        .iter()
        .any(|d| d.document_id == "doc:priv:labeled-public"));
    assert!(other_list
        .documents
        .iter()
        .any(|d| d.document_id == "doc:shared:read-by-other"));

    let other_read = other_rt
        .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            document_ids: vec![
                "doc:priv:labeled-public".to_string(),
                "doc:shared:read-by-other".to_string(),
            ],
        })
        .expect("read shared doc as non-governor");
    assert_eq!(other_read.documents.len(), 1);
    assert_eq!(
        other_read.documents[0].owner_ref,
        owner_ref("doc:shared:read-by-other")
    );
    assert_eq!(
        other_read.missing_document_ids,
        vec!["doc:priv:labeled-public".to_string()]
    );

    let other_recall = other_rt
        .recall(MemoryRecallRequest {
            query: "Secret_private_publicruntime_sentinel".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("recall secret check");
    assert!(other_recall.delivery_report.rendered_capsules.is_empty());

    let space_id = default_memory_space_id("owner-default");
    let gov_subject = other_rt
        .config()
        .subject_registry
        .system_governor()
        .expect("active system governor")
        .subject_id
        .clone();
    let gov_scope = MemoryArchiveScope::subject(space_id, gov_subject).expect("gov scope");
    let export_err = other_rt
        .export_memory_space(MemorySpaceExportRequest {
            scope: gov_scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .expect_err("non-governor writer must not export governor archive with IncludePrivate");
    assert!(export_err
        .to_string()
        .contains("memory_archive_private_material_denied"));

    let exported = other_rt
        .export_memory_space(MemorySpaceExportRequest {
            scope: gov_scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .expect("non-governor writer may export shared archive with ExcludePrivate");
    let import_err = other_rt
        .import_memory_space(MemorySpaceImportRequest {
            scope: gov_scope,
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive: exported.archive,
        })
        .expect_err("non-governor writer must not import governor archive with IncludePrivate");
    assert!(import_err
        .to_string()
        .contains("memory_archive_private_material_denied"));
}
