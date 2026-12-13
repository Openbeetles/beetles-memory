#[path = "support/allocation.rs"]
pub mod allocation;
#[path = "governed_knowledge_k2_contract/ownership.rs"]
mod ownership;
mod support;

use std::sync::Arc;

use bm_core::memory::canonical_recall_evidence_group;
use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, governed_evidence_document_content_digest,
    EvidenceDocumentScope, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance,
    MemoryCandidateContent, MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment,
    MemoryCandidateTarget, MemoryCapabilityPolicy, MemoryEvidenceAuthority,
    MemoryEvidenceDependentReconcileRequest, MemoryEvidenceDocumentListRequest,
    MemoryEvidenceDocumentMutation, MemoryIdentity, MemoryLogicalEvidenceDocumentReplaceRequest,
    MemoryLongTermControlView, MemoryLongTermListRequest, MemoryLongTermMutation,
    MemoryLongTermMutationRequest, MemoryLongTermTarget, MemoryPrivacyClass, MemoryPrivacyPolicy,
    MemoryProjectionRequest, MemoryRecallRequest, MemoryRecallTemporalOperation, MemoryRuntime,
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
        .expect("build k2 test runtime")
}

#[allow(clippy::too_many_arguments)]
fn make_part_draft(
    mounted_subject_id: &str,
    document_id: &str,
    scope: EvidenceDocumentScope,
    privacy: MemoryPrivacyClass,
    source_revision: u64,
    collection_id: Option<&str>,
    logical_document_id: Option<&str>,
    part_index: Option<u16>,
    part_count: Option<u16>,
    valid_until: Option<u64>,
    body: &str,
) -> Box<GovernedEvidenceDocumentDraft> {
    let source_locator = format!("opaque://k2-contract/{document_id}");
    let canonical_evidence_group =
        canonical_recall_evidence_group(&format!("k2_contract:{document_id}"));
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:main".to_string(),
        ordinal: 0,
        body: body.chars().take(1024).collect(),
    }];
    Box::new(GovernedEvidenceDocumentDraft {
        memory_space_id: default_memory_space_id("owner-default"),
        mounted_subject_id: mounted_subject_id.to_string(),
        document_id: document_id.to_string(),
        scope,
        collection_id: collection_id.map(str::to_string),
        logical_document_id: logical_document_id.map(str::to_string),
        part_index,
        part_count,
        valid_from: None,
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

fn evidence_rev_ref(document_id: &str, owner_revision: u64) -> GovernedOwnerRevisionRef {
    GovernedOwnerRevisionRef::try_new(
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, document_id),
        owner_revision,
    )
    .expect("valid evidence revision ref")
}

fn make_long_term_candidate(
    candidate_id: &str,
    topic: &str,
    body: &str,
    keyword: &str,
    governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
) -> MemoryWriteCandidate {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: topic.to_string(),
    };
    MemoryWriteCandidate {
        candidate_id: candidate_id.to_string(),
        authority: MemoryEvidenceAuthority::UserAsserted,
        target: target.clone(),
        long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
        privacy: MemoryPrivacyClass::SharedWithSubject,
        content: MemoryCandidateContent::Text {
            topic: topic.to_string(),
            body: body.to_string(),
            keywords: vec![keyword.to_string()],
        },
        evidence_refs: vec![format!("citation:{candidate_id}")],
        canonical_entities: Vec::new(),
        semantic_judgment: Some(MemoryCandidateSemanticJudgment {
            source: MemorySemanticJudgmentSource::LlmGovernance,
            decision: MemoryCandidateSemanticDecision::Accept,
            governed_target: Some(target),
            reason: "derived_from_governed_knowledge".to_string(),
        }),
        governed_evidence_refs,
    }
}

#[test]
fn governed_evidence_refs_admission_and_lineage_across_create_correct_and_supersede() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &default_agent_subject_id("agent-reader"),
            "Support Reader",
        ))
        .expect("register agent-reader");
    let now_secs = 1_800_000_000;
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-w1",
        registry.clone(),
        true,
        now_secs,
    );
    let reader = build_scoped_runtime(
        platform,
        "agent-reader",
        "chat-r1",
        registry,
        false,
        now_secs,
    );

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:writer:secret",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("private"),
                    None,
                    None,
                    None,
                    None,
                    "Writer private draft note.",
                ),
            }],
        })
        .expect("write subject private doc");
    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:shared:warranty",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("warranty"),
                    None,
                    None,
                    None,
                    None,
                    "Extended warranty lasts 24 months for flagship items.",
                ),
            }],
        })
        .expect("write shared warranty doc rev 1");

    for (cid, bad_ref, expected_err) in [
        (
            "cand-missing",
            evidence_rev_ref("doc:absent", 1),
            "long_term_governed_evidence_missing",
        ),
        (
            "cand-bad-rev",
            evidence_rev_ref("doc:shared:warranty", 9),
            "long_term_governed_evidence_revision_mismatch",
        ),
        (
            "cand-other-subject",
            evidence_rev_ref("doc:writer:secret", 1),
            "long_term_governed_evidence_not_visible",
        ),
    ] {
        let err = reader
            .write(MemoryWriteRequest::Candidates {
                candidates: vec![make_long_term_candidate(
                    cid,
                    "warranty_rule",
                    "Derived rule referencing bad doc.",
                    "warranty",
                    vec![bad_ref],
                )],
            })
            .expect_err("forged or invisible evidence ref must fail closed");
        assert!(err.to_string().contains(expected_err), "got error: {err}");
    }

    let create = reader
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![make_long_term_candidate(
                "cand-valid",
                "warranty_rule",
                "Flagship extended warranty covers 24 months.",
                "warranty",
                vec![evidence_rev_ref("doc:shared:warranty", 1)],
            )],
        })
        .expect("valid governed_evidence_ref admitted on Create");
    assert!(create.accepted);

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:shared:warranty",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    2,
                    Some("warranty"),
                    None,
                    None,
                    None,
                    None,
                    "Extended warranty lasts 36 months for flagship items.",
                ),
            }],
        })
        .expect("advance shared doc to rev 2");

    let list = reader
        .list_long_term_memory(MemoryLongTermListRequest {
            query: bm_core::memory::LongTermMemoryQuery::default(),
            cursor: None,
            limit: 10,
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("list long-term");
    assert_eq!(list.records.len(), 1);
    let record_id = list.records[0].record.id.clone();

    let blocked_proj = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "warranty flagship".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project while stale");
    assert!(!blocked_proj
        .provider_payload()
        .system_memory_block()
        .contains("Flagship extended warranty covers 24 months."));

    // Even dry_run=true must reject stale or nonexistent governed_evidence_refs.
    reader
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Fact,
                    topic: "warranty_rule".to_string(),
                    content: "Dry run stale check.".to_string(),
                    keywords: vec!["warranty".to_string()],
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    source_chat_id: Some("chat-r1".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["citation:cand-valid-dry".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(now_secs + 1),
                    source_revision: Some(2),
                    governed_evidence_refs: vec![evidence_rev_ref("doc:shared:warranty", 1)],
                },
            },
            reason: "dry_run_rejects_stale_ref".to_string(),
            dry_run: true,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect_err("dry_run Correct with stale evidence ref must fail closed");

    let correct = reader
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Fact,
                    topic: "warranty_rule".to_string(),
                    content: "Flagship extended warranty now covers 36 months.".to_string(),
                    keywords: vec!["warranty".to_string()],
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    source_chat_id: Some("chat-r1".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["citation:cand-valid-v2".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(now_secs + 1),
                    source_revision: Some(2),
                    governed_evidence_refs: vec![evidence_rev_ref("doc:shared:warranty", 2)],
                },
            },
            reason: "sync_warranty_to_rev2".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("Correct with rev 2 ref succeeds");
    assert!(correct.accepted);

    let unblocked_proj = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "warranty flagship".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project after Correct");
    assert!(unblocked_proj
        .provider_payload()
        .system_memory_block()
        .contains("Flagship extended warranty now covers 36 months."));

    let source_scope = list.records[0].record.source_scope;
    assert_eq!(source_scope, bm_sdk::LongTermMemorySourceScope::User);
    let supersession = |source_scope| MemoryLongTermMutationRequest {
        operation: MemoryLongTermMutation::Supersede {
            target: MemoryLongTermTarget::RecordId(record_id.clone()),
            replacement: LongTermMemoryDraft {
                kind: LongTermMemoryKind::Fact,
                topic: "warranty_rule_v2".to_string(),
                content: "Replacement flagship warranty terms at 36 months.".to_string(),
                keywords: vec!["warranty".to_string()],
                privacy: MemoryPrivacyClass::SharedWithSubject,
                source_chat_id: Some("chat-r1".to_string()),
                source_type: None,
                source_scope,
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
                confidence: None,
                freshness: None,
                stale_hint: None,
                supporting_citations: vec!["citation:cand-valid-v3".to_string()],
                canonical_entities: Vec::new(),
                evidence_count: Some(1),
                observed_at: Some(now_secs + 2),
                source_revision: Some(3),
                governed_evidence_refs: vec![evidence_rev_ref("doc:shared:warranty", 2)],
            },
        },
        reason: "supersede_warranty_slot".to_string(),
        dry_run: false,
        mode_input: RuntimeLifecycleModeInput::default(),
    };
    // Unlike a correction, a new Fact lineage defaults to World. The shared
    // document does not authorize widening the original user assertion.
    let widened = reader.mutate_long_term_memory(supersession(None)).unwrap();
    assert!(!widened.accepted);
    assert_eq!(widened.policy_decision.reason, "source_scope_expansion");
    assert!(widened.affected_records.is_empty());
    assert!(widened.tombstones.is_empty());
    let supersede = reader
        .mutate_long_term_memory(supersession(Some(source_scope)))
        .expect("Supersede with rev 2 ref succeeds");
    assert!(
        supersede.accepted,
        "supersede rejected: {}",
        supersede.policy_decision.reason
    );
    assert_eq!(supersede.tombstones.len(), 1);
    assert_eq!(supersede.tombstones[0].record_id, record_id);

    let sup_proj = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "warranty flagship".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project after Supersede");
    assert!(sup_proj
        .provider_payload()
        .system_memory_block()
        .contains("Replacement flagship warranty terms at 36 months."));
    assert!(!sup_proj
        .provider_payload()
        .system_memory_block()
        .contains("Flagship extended warranty now covers 36 months."));
}

#[test]
fn source_doc_drift_blocks_recall_and_projection_immediately_then_reconciles_in_batches() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &default_agent_subject_id("agent-reader"),
            "Support Reader",
        ))
        .expect("register agent-reader");
    let now_secs = 1_800_000_000;
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-w1",
        registry.clone(),
        true,
        now_secs,
    );
    let reader = build_scoped_runtime(
        platform,
        "agent-reader",
        "chat-r1",
        registry,
        false,
        now_secs,
    );

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:cs:refund",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("refund"),
                    None,
                    None,
                    None,
                    Some(now_secs + 3600),
                    "Global refund policy permits free returns.",
                ),
            }],
        })
        .expect("write shared refund doc rev 1");

    reader
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![
                make_long_term_candidate(
                    "c-a",
                    "rule_a",
                    "Derived verdict_free_return_alpha allows free return.",
                    "amber_clause_a",
                    vec![evidence_rev_ref("doc:cs:refund", 1)],
                ),
                make_long_term_candidate(
                    "c-b",
                    "rule_b",
                    "Derived verdict_vip_orders_beta applies to VIP orders.",
                    "amber_clause_b",
                    vec![evidence_rev_ref("doc:cs:refund", 1)],
                ),
                make_long_term_candidate(
                    "c-c",
                    "rule_c",
                    "Derived verdict_no_restock_gamma waives restocking fee.",
                    "amber_clause_c",
                    vec![evidence_rev_ref("doc:cs:refund", 1)],
                ),
            ],
        })
        .expect("seed 3 derived long-term memories");

    let initial_recall = reader
        .recall(MemoryRecallRequest {
            query: "amber_clause_a amber_clause_b amber_clause_c".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("initial recall succeeds");
    assert_eq!(initial_recall.delivery_report.rendered_capsules.len(), 3);

    let initial_project = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "amber_clause_a".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("initial project includes derived memory");
    assert!(initial_project
        .provider_payload()
        .system_memory_block()
        .contains("verdict_free_return_alpha"));

    // Update source doc in O(1) without touching the 3 long-term records.
    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    "doc:cs:refund",
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    2,
                    Some("refund"),
                    None,
                    None,
                    None,
                    Some(now_secs + 3600),
                    "Global refund policy changed strictly.",
                ),
            }],
        })
        .expect("update shared refund doc to rev 2");

    let blocked_recall = reader
        .recall(MemoryRecallRequest {
            query: "amber_clause_a amber_clause_b amber_clause_c".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("post-drift recall executes");
    assert!(blocked_recall.delivery_report.rendered_capsules.is_empty());

    let blocked_project = reader
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "amber_clause_a amber_clause_b amber_clause_c".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("post-drift project excludes blocked records");
    let block = blocked_project.provider_payload().system_memory_block();
    assert!(!block.contains("verdict_free_return_alpha"));
    assert!(!block.contains("verdict_vip_orders_beta"));
    assert!(!block.contains("verdict_no_restock_gamma"));

    let dry = reader
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 2,
            reason: None,
            dry_run: true,
        })
        .expect("dry run reconcile");
    assert!(dry.scanned_long_term_records >= 3);
    assert_eq!(dry.drifted_record_ids.len(), 2);
    assert!(dry.marked_stale_record_ids.is_empty());
    assert_eq!(dry.remaining_drifted_count, 3);

    let batch1 = reader
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 2,
            reason: Some("refund_policy_rev2_drift".to_string()),
            dry_run: false,
        })
        .expect("first mark-stale batch");
    assert_eq!(batch1.marked_stale_record_ids.len(), 2);
    assert_eq!(batch1.remaining_drifted_count, 1);

    let batch2 = reader
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 2,
            reason: Some("refund_policy_rev2_drift".to_string()),
            dry_run: false,
        })
        .expect("second mark-stale batch");
    assert_eq!(batch2.marked_stale_record_ids.len(), 1);
    assert_eq!(batch2.remaining_drifted_count, 0);

    let batch3 = reader
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 2,
            reason: None,
            dry_run: false,
        })
        .expect("idempotent third reconcile");
    assert!(batch3.drifted_record_ids.is_empty());
    assert!(batch3.marked_stale_record_ids.is_empty());
    assert_eq!(batch3.remaining_drifted_count, 0);
}

#[test]
#[cfg(feature = "sqlite-store")]
fn list_evidence_documents_paginates_200_large_documents_under_2mb_desktop_budget() {
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let temp_dir = TempDirGuard(
        std::env::temp_dir().join(format!("bm-k2-200-docs-{}-{unique}", std::process::id())),
    );
    std::fs::create_dir_all(&temp_dir.0).expect("create temp dir");
    let profile = support::host_embedded_profile();
    let platform = support::open_memory_store(
        bm_sdk::StoreBackendConfig::sqlite(temp_dir.0.join("k2_200_docs.db"), profile)
            .expect("sqlite config"),
    )
    .expect("open sqlite store");
    let now_secs = 1_800_000_000;
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    let writer = build_scoped_runtime(
        platform,
        "agent-writer",
        "chat-200",
        registry,
        true,
        now_secs,
    );
    let body = "Handbook standard shared rule clause padding entry. ".repeat(320);
    assert!(body.len() > 15_000);

    let measure_page = |count| {
        let db = rusqlite::Connection::open_with_flags(
            temp_dir.0.join("k2_200_docs.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let manifest_bytes: i64 = db.query_row(
            "SELECT SUM(octet_length(value_json)) FROM bm_kv WHERE namespace='governed_evidence_source_claim_manifests'",
            [], |row| row.get(0),
        ).unwrap();
        let start = std::time::Instant::now();
        let (page, peak, largest) = allocation::measure(|| {
            writer
                .list_evidence_documents(MemoryEvidenceDocumentListRequest {
                    memory_space_id: default_memory_space_id("owner-default"),
                    scope: None,
                    collection_id: None,
                    logical_document_id: None,
                    include_expired: true,
                    cursor: None,
                    limit: 10,
                })
                .unwrap()
        });
        let elapsed = start.elapsed();
        assert_eq!(page.total_matched, count);
        assert_eq!(page.documents.len(), 10);
        eprintln!("documents={count} page=10 manifest_bytes={manifest_bytes} peak_heap={peak} largest_allocation={largest} elapsed={elapsed:?}");
        manifest_bytes
    };
    let mut previous_bytes = 0;
    for batch_start in (0..100usize).step_by(10) {
        writer
            .refresh_runtime_resource_snapshot()
            .expect("refresh resource snapshot");
        let mutations = (batch_start..batch_start + 10)
            .map(|idx| {
                let expired = idx < 10;
                MemoryEvidenceDocumentMutation::Upsert {
                    draft: make_part_draft(
                        &default_agent_subject_id("agent-writer"),
                        &format!("doc:priv:{idx:03}"),
                        EvidenceDocumentScope::SubjectPrivate,
                        MemoryPrivacyClass::SharedWithSubject,
                        1,
                        Some("notes_local"),
                        Some(&format!("logical:priv:{idx:03}")),
                        Some(1),
                        Some(1),
                        expired.then_some(now_secs - 10),
                        &body,
                    ),
                }
            })
            .collect();
        writer
            .write(MemoryWriteRequest::GovernedEvidenceDocuments { mutations })
            .expect("write private bulk batch");
        if matches!(batch_start, 0 | 40 | 90) {
            let bytes = measure_page(batch_start + 10);
            assert!(bytes > previous_bytes);
            previous_bytes = bytes;
        }
    }

    for batch_start in (0..100usize).step_by(10) {
        writer
            .refresh_runtime_resource_snapshot()
            .expect("refresh resource snapshot");
        let mutations = (batch_start..batch_start + 10)
            .map(|idx| MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &default_agent_subject_id("agent-writer"),
                    &format!("doc:pub:{idx:03}"),
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("kb_shared"),
                    Some(&format!("logical:pub:{idx:03}")),
                    Some(1),
                    Some(1),
                    None,
                    &body,
                ),
            })
            .collect();
        writer
            .write(MemoryWriteRequest::GovernedEvidenceDocuments { mutations })
            .expect("write shared bulk batch");
    }
    assert!(measure_page(200) > previous_bytes);

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut cursor = None;
    loop {
        let page = writer
            .list_evidence_documents(MemoryEvidenceDocumentListRequest {
                memory_space_id: default_memory_space_id("owner-default"),
                scope: None,
                collection_id: None,
                logical_document_id: None,
                include_expired: true,
                cursor,
                limit: 50,
            })
            .expect("paginate 200 documents");
        assert_eq!(page.total_matched, 200);
        assert!(page.store_snapshot_consistent);
        for doc in page.documents {
            assert!(seen_ids.insert(doc.document_id));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen_ids.len(), 200);

    let active_only = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: None,
            collection_id: None,
            logical_document_id: None,
            include_expired: false,
            cursor: None,
            limit: 10,
        })
        .expect("list excluding expired");
    assert_eq!(active_only.total_matched, 190);

    let shared_collection = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: Some(EvidenceDocumentScope::SpaceShared),
            collection_id: Some("kb_shared".to_string()),
            logical_document_id: None,
            include_expired: false,
            cursor: None,
            limit: 50,
        })
        .expect("list shared collection");
    assert_eq!(shared_collection.total_matched, 100);
}

#[test]
fn replace_logical_evidence_document_shrinks_parts_atomically_and_chunks_oversized_batches() {
    let profile = support::host_embedded_profile();
    let platform = support::empty_store_platform(profile);
    let now_secs = 1_800_000_000;
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    let writer = build_scoped_runtime(
        platform,
        "agent-writer",
        "chat-replace",
        registry,
        true,
        now_secs,
    );
    let space_id = default_memory_space_id("owner-default");

    let initial_parts: Vec<_> = (1..=3u16)
        .map(|part| {
            *make_part_draft(
                &default_agent_subject_id("agent-writer"),
                &format!("handbook:alpha:part-{part}"),
                EvidenceDocumentScope::SpaceShared,
                MemoryPrivacyClass::PublicRuntime,
                1,
                Some("handbooks"),
                Some("handbook:alpha"),
                Some(part),
                Some(3),
                None,
                &format!("Handbook alpha initial section part {part}."),
            )
        })
        .collect();
    let seed = writer
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SpaceShared,
            collection_id: Some("handbooks".to_string()),
            logical_document_id: "handbook:alpha".to_string(),
            parts: initial_parts,
        })
        .expect("seed 3-part logical document");
    assert!(seed.accepted);
    assert!(seed.single_transaction_atomic);
    assert_eq!(seed.created, 3);

    let shrunk = writer
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SpaceShared,
            collection_id: Some("handbooks".to_string()),
            logical_document_id: "handbook:alpha".to_string(),
            parts: vec![*make_part_draft(
                &default_agent_subject_id("agent-writer"),
                "handbook:alpha:part-1",
                EvidenceDocumentScope::SpaceShared,
                MemoryPrivacyClass::PublicRuntime,
                2,
                Some("handbooks"),
                Some("handbook:alpha"),
                Some(1),
                Some(1),
                None,
                "Handbook alpha consolidated single-part revision.",
            )],
        })
        .expect("shrink 3 parts down to 1");
    assert!(shrunk.accepted);
    assert!(shrunk.single_transaction_atomic);
    assert_eq!(shrunk.updated, 1);
    assert_eq!(shrunk.deleted, 2);
    let after_shrink = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: space_id.clone(),
            scope: Some(EvidenceDocumentScope::SpaceShared),
            collection_id: None,
            logical_document_id: Some("handbook:alpha".to_string()),
            include_expired: true,
            cursor: None,
            limit: 16,
        })
        .expect("list shrunk logical document");
    assert_eq!(after_shrink.documents.len(), 1);
    assert_eq!(after_shrink.documents[0].part_count, Some(1));

    assert_eq!(
        writer
            .runtime_budget()
            .evidence_document_budget
            .max_total_bytes_per_transaction,
        1024 * 1024
    );
    // 7 parts x ~180 KB > 1 MB desktop max_total_bytes_per_transaction -> chunks cleanly.
    let big_body = "Large handbook shared filler block for chunked logical replace. ".repeat(2750);
    assert!(big_body.len() > 175_000);
    let oversized_parts: Vec<_> = (1..=7u16)
        .map(|part| {
            *make_part_draft(
                &default_agent_subject_id("agent-writer"),
                &format!("handbook:big:part-{part}"),
                EvidenceDocumentScope::SubjectPrivate,
                MemoryPrivacyClass::SharedWithSubject,
                1,
                Some("handbooks"),
                Some("handbook:big"),
                Some(part),
                Some(7),
                None,
                &big_body,
            )
        })
        .collect();
    let chunked = writer
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SubjectPrivate,
            collection_id: Some("handbooks".to_string()),
            logical_document_id: "handbook:big".to_string(),
            parts: oversized_parts,
        })
        .expect("oversized 7-part replace commits in multiple safe transactions");
    assert!(chunked.accepted);
    assert!(!chunked.single_transaction_atomic);
    assert!(chunked.transactions_committed >= 2);
    assert_eq!(chunked.created, 7);
    let listed_big = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: space_id,
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: None,
            logical_document_id: Some("handbook:big".to_string()),
            include_expired: true,
            cursor: None,
            limit: 16,
        })
        .expect("list 7-part oversized document");
    assert_eq!(listed_big.total_matched, 7);
}

#[test]
fn subject_private_evidence_rejects_cross_subject_ltm_and_reconcile_preserves_verify_hint() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let mut registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            &default_agent_subject_id("agent-other"),
            "Other Agent",
        ))
        .expect("register agent-other");
    let now_secs = 1_800_000_000;
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-priv-ltm",
        registry.clone(),
        true,
        now_secs,
    );
    let writer_subject = default_agent_subject_id("agent-writer");

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &writer_subject,
                    "doc:priv:only-writer",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("priv"),
                    None,
                    None,
                    None,
                    None,
                    "Private evidence belonging strictly to agent-writer.",
                ),
            }],
        })
        .expect("seed private evidence");

    let err = writer
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![make_long_term_candidate(
                "cand-cross-subj",
                "bad_cross",
                "AllSubjects memory must not bind a SubjectPrivate document.",
                "cross_subj",
                vec![evidence_rev_ref("doc:priv:only-writer", 1)],
            )],
        })
        .expect_err("AllSubjects LTM referencing SubjectPrivate doc must fail closed");
    assert!(err
        .to_string()
        .contains("long_term_governed_evidence_scope_visibility_mismatch"));

    let mut scoped_cand = make_long_term_candidate(
        "cand-single-subj",
        "verify_hint_preserve",
        "Single-subject memory with VerifyAgainstCurrentState hint.",
        "verify_preserve",
        vec![evidence_rev_ref("doc:priv:only-writer", 1)],
    );
    scoped_cand.long_term_subject_visibility =
        Some(MemorySubjectVisibilityPolicy::OnlySubjects(vec![
            writer_subject.clone(),
        ]));
    let ok = writer
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![scoped_cand],
        })
        .expect("single-subject LTM referencing own SubjectPrivate doc succeeds");
    assert!(ok.accepted);

    let record_id = writer
        .list_long_term_memory(MemoryLongTermListRequest {
            query: bm_core::memory::LongTermMemoryQuery::default(),
            cursor: None,
            limit: 10,
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("list LTM")
        .records[0]
        .record
        .id
        .clone();
    writer
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::MarkStale {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                stale_hint: bm_core::memory::LongTermMemoryStaleHint::VerifyAgainstCurrentState,
            },
            reason: "set_verify_against_current_state".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("mark VerifyAgainstCurrentState");

    writer
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &writer_subject,
                    "doc:priv:only-writer",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    2,
                    Some("priv"),
                    None,
                    None,
                    None,
                    None,
                    "Updated private evidence rev 2.",
                ),
            }],
        })
        .expect("advance private evidence to rev 2");

    let reconcile = writer
        .reconcile_stale_evidence_dependents(MemoryEvidenceDependentReconcileRequest {
            max_records: 16,
            reason: Some("reconcile_check".to_string()),
            dry_run: false,
        })
        .expect("reconcile");
    assert!(reconcile.marked_stale_record_ids.is_empty());

    let detail = writer
        .list_long_term_memory(MemoryLongTermListRequest {
            query: bm_core::memory::LongTermMemoryQuery::default(),
            cursor: None,
            limit: 10,
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("list LTM after reconcile")
        .records
        .into_iter()
        .find(|item| item.record.id == record_id)
        .expect("target LTM record");
    assert_eq!(
        detail.record.stale_hint,
        bm_core::memory::LongTermMemoryStaleHint::VerifyAgainstCurrentState
    );
    drop(platform);
}

#[test]
fn replace_logical_hardening_and_manifest_only_evidence_gate_above_read_cap() {
    let profile = support::host_test_profile();
    let platform = support::empty_store_platform(profile);
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-writer").expect("registry");
    let now_secs = 1_800_000_000;
    let writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-hardening",
        registry.clone(),
        true,
        now_secs,
    );
    let no_shared_writer = build_scoped_runtime(
        platform.clone(),
        "agent-writer",
        "chat-no-shared",
        registry.clone(),
        false,
        now_secs,
    );
    let mut write_only_policy = MemoryCapabilityPolicy::strict_profile();
    write_only_policy.recall_enabled = false;
    let write_only = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-writer", "owner-default").expect("identity"))
        .scope(MemoryScope::new("llm.gateway", "chat-write-only").expect("scope"))
        .store(platform.clone())
        .subject_registry(registry)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: default_memory_space_id("owner-default"),
            mounted_subject_id: default_agent_subject_id("agent-writer"),
            actor_subject_id: default_agent_subject_id("agent-writer"),
            agent_id: "agent-writer".to_string(),
            relationship_scope: None,
            projection_policy: "subject_aware_default".to_string(),
            write_policy: "subject_candidate_then_space_governance".to_string(),
        })
        .clock(support::fixed_clock(now_secs))
        .capability_policy(write_only_policy)
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .space_knowledge_write_allowed(true)
        .build()
        .expect("write-only runtime");

    let space_id = default_memory_space_id("owner-default");
    let writer_subj = default_agent_subject_id("agent-writer");

    // 1. Empty parts on SpaceShared without permission must fail at entry.
    no_shared_writer
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SpaceShared,
            collection_id: Some("col_a".to_string()),
            logical_document_id: "shared:empty-check".to_string(),
            parts: Vec::new(),
        })
        .expect_err("empty SpaceShared replace without permission must fail");

    // 2. Write-only runtime (capabilities.recall disabled) can replace logical docs + collection isolation works.
    let seed_a = *make_part_draft(
        &writer_subj,
        "col_a:same:p1",
        EvidenceDocumentScope::SubjectPrivate,
        MemoryPrivacyClass::SharedWithSubject,
        1,
        Some("col_a"),
        Some("same-logical"),
        Some(1),
        Some(1),
        None,
        "Collection A content stays intact.",
    );
    let seed_b = *make_part_draft(
        &writer_subj,
        "col_b:same:p1",
        EvidenceDocumentScope::SubjectPrivate,
        MemoryPrivacyClass::SharedWithSubject,
        1,
        Some("col_b"),
        Some("same-logical"),
        Some(1),
        Some(1),
        None,
        "Collection B content stays intact.",
    );
    assert!(
        write_only
            .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
                memory_space_id: space_id.clone(),
                scope: EvidenceDocumentScope::SubjectPrivate,
                collection_id: Some("col_a".to_string()),
                logical_document_id: "same-logical".to_string(),
                parts: vec![seed_a],
            })
            .expect("write-only replace col_a")
            .accepted
    );
    assert!(
        write_only
            .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
                memory_space_id: space_id.clone(),
                scope: EvidenceDocumentScope::SubjectPrivate,
                collection_id: Some("col_b".to_string()),
                logical_document_id: "same-logical".to_string(),
                parts: vec![seed_b],
            })
            .expect("write-only replace col_b")
            .accepted
    );
    write_only
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SubjectPrivate,
            collection_id: Some("col_a".to_string()),
            logical_document_id: "same-logical".to_string(),
            parts: Vec::new(),
        })
        .expect("delete col_a same-logical");
    let col_b_remaining = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: space_id.clone(),
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: Some("col_b".to_string()),
            logical_document_id: Some("same-logical".to_string()),
            include_expired: true,
            cursor: None,
            limit: 10,
        })
        .expect("col_b must survive col_a delete");
    assert_eq!(col_b_remaining.documents.len(), 1);

    // 3. Multi-txn pre-validation rejects bad last part BEFORE committing earlier part.
    let big_ok = "Preflight valid part padding. ".repeat(6000);
    let mut bad_last = *make_part_draft(
        &writer_subj,
        "preflight:p2",
        EvidenceDocumentScope::SubjectPrivate,
        MemoryPrivacyClass::SharedWithSubject,
        1,
        Some("preflight"),
        Some("preflight-doc"),
        Some(2),
        Some(2),
        None,
        &big_ok,
    );
    bad_last.content_digest = "0".repeat(64);
    writer
        .replace_logical_evidence_document(MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: space_id.clone(),
            scope: EvidenceDocumentScope::SubjectPrivate,
            collection_id: Some("preflight".to_string()),
            logical_document_id: "preflight-doc".to_string(),
            parts: vec![
                *make_part_draft(
                    &writer_subj,
                    "preflight:p1",
                    EvidenceDocumentScope::SubjectPrivate,
                    MemoryPrivacyClass::SharedWithSubject,
                    1,
                    Some("preflight"),
                    Some("preflight-doc"),
                    Some(1),
                    Some(2),
                    None,
                    &big_ok,
                ),
                bad_last,
            ],
        })
        .expect_err("corrupt part 2 must fail pre-validation before part 1 commits");
    let preflight_list = writer
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: space_id,
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: Some("preflight".to_string()),
            logical_document_id: None,
            include_expired: true,
            cursor: None,
            limit: 10,
        })
        .expect("list preflight");
    assert!(preflight_list.documents.is_empty());

    // 4. Manifest-only read gate works across 20 distinct evidence docs without cap truncation.
    for batch in (0..20usize).step_by(10) {
        writer.refresh_runtime_resource_snapshot().expect("snap");
        let docs: Vec<_> = (batch..batch + 10)
            .map(|i| MemoryEvidenceDocumentMutation::Upsert {
                draft: make_part_draft(
                    &writer_subj,
                    &format!("doc:many:{i:02}"),
                    EvidenceDocumentScope::SpaceShared,
                    MemoryPrivacyClass::PublicRuntime,
                    1,
                    Some("many"),
                    None,
                    None,
                    None,
                    None,
                    &format!("Distinct evidence clause many_{i:02}."),
                ),
            })
            .collect();
        writer
            .write(MemoryWriteRequest::GovernedEvidenceDocuments { mutations: docs })
            .expect("write 20 distinct evidence docs");
    }
    let candidates: Vec<_> = (0..20usize)
        .map(|i| {
            make_long_term_candidate(
                &format!("cand-many-{i:02}"),
                &format!("many_topic_{i:02}"),
                &format!("Derived fact verdict_many_{i:02} backed by doc:many:{i:02}."),
                &format!("many_kw_{i:02}"),
                vec![evidence_rev_ref(&format!("doc:many:{i:02}"), 1)],
            )
        })
        .collect();
    writer
        .write(MemoryWriteRequest::Candidates { candidates })
        .expect("bind 20 LTMs to 20 distinct evidence docs");
    let recall_19 = writer
        .recall(MemoryRecallRequest {
            query: "many_kw_19".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("recall 20th evidence-backed LTM");
    assert!(recall_19
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|c| c.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm));
}
