#![cfg(feature = "nonproduction-replay-harness")]

mod support;

use std::sync::{Arc, Mutex};

use bm_core::memory::{
    canonical_evidence_ref_from_source, governed_memory_recall_candidate_id, CanonicalEntityKey,
    CanonicalEntityKind, CanonicalEntityRef, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermControlOperation, LongTermMemoryControlRevision, LONG_TERM_CONTROL_REVISION_NAMESPACE,
};
use bm_sdk::{
    default_agent_subject_id, primary_human_subject_id, LongTermMemoryDraft, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemorySourceScope, MemoryAuditEvent, MemoryAuditSink,
    MemoryEvidenceAuthority, MemoryIdentity, MemoryLongTermControlView,
    MemoryLongTermDetailRequest, MemoryLongTermMutation, MemoryLongTermMutationRequest,
    MemoryLongTermTarget, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest,
    MemoryRecallRequest, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    MemorySubjectVisibilityPolicy, MemoryWriteRequest, ParsedLongTermMemoryExtraction,
    PressureLevel, QueryFacetInput, RuntimeLifecycleModeInput, SubjectDescriptor, SubjectRegistry,
    SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1,
};

use support::empty_store_platform;

const SHARED_FACT: &str = "The shared release train is named Copper Finch.";
const FACET_ONLY_SENTINEL: &str = "PSV1_FACET_ONLY_PRIVATE_SENTINEL";
const SUPERSEDE_SENTINEL: &str = "PSV1_RESTRICTED_SUPERSEDE_SENTINEL";

#[derive(Clone, Default)]
struct RecordingAuditSink {
    events: Arc<Mutex<Vec<MemoryAuditEvent>>>,
}

impl MemoryAuditSink for RecordingAuditSink {
    fn record(&self, event: MemoryAuditEvent) {
        self.events.lock().expect("audit lock").push(event);
    }
}

impl RecordingAuditSink {
    fn events(&self) -> Vec<MemoryAuditEvent> {
        self.events.lock().expect("audit lock").clone()
    }
}

fn two_agent_registry() -> SubjectRegistry {
    let mut registry =
        SubjectRegistry::single_agent_default("owner-shared", "agent-a").expect("registry");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("agent-b"),
            "Agent B",
        ))
        .expect("agent-b subject");
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("agent-c"),
            "Agent C",
        ))
        .expect("agent-c subject");
    registry
}

fn runtime_for_subject(
    platform: MemoryStoreHandle,
    registry: SubjectRegistry,
    agent_id: &str,
) -> MemoryRuntime {
    let mut privacy = MemoryPrivacyPolicy::standard_private_boundary();
    privacy.private_plane_projection_allowed = true;
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, "owner-shared").expect("identity"))
        .scope(MemoryScope::new("sdk.direct", "shared-chat").expect("scope"))
        .store(platform)
        .subject_registry(registry)
        .privacy_policy(privacy)
        .build()
        .expect("subject runtime")
}

fn runtime_for_subject_with_audit(
    platform: MemoryStoreHandle,
    registry: SubjectRegistry,
    agent_id: &str,
    audit_sink: Arc<dyn MemoryAuditSink>,
) -> MemoryRuntime {
    let mut privacy = MemoryPrivacyPolicy::standard_private_boundary();
    privacy.private_plane_projection_allowed = true;
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(agent_id, "owner-shared").expect("identity"))
        .scope(MemoryScope::new("sdk.direct", "shared-chat").expect("scope"))
        .store(platform)
        .subject_registry(registry)
        .privacy_policy(privacy)
        .audit_sink(audit_sink)
        .build()
        .expect("subject runtime with audit")
}

fn provision_subject_projection_soul(runtime: &MemoryRuntime, identity_anchor: &str) {
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: format!("subject-projection-{identity_anchor}"),
            human_actor_subject_id: primary_human_subject_id("owner-shared"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some(identity_anchor.to_string()),
                    character_tendencies: vec![identity_anchor.to_string()],
                    priority_constitution: vec!["preserve subject ownership".to_string()],
                    non_negotiables: vec!["do not claim another subject's Soul".to_string()],
                    default_response_mode: Some(identity_anchor.to_string()),
                    default_initiative_posture: None,
                    default_relationship_posture: None,
                    boundary_doctrine: None,
                    truth_seeking_commitment: None,
                    self_preservation_doctrine: None,
                    repair_doctrine: None,
                    change_principle: None,
                }
                .canonicalize()
                .expect("canonical subject projection seed"),
            ),
            source_asserted_at: Some(1_700_000_000),
        })
        .expect("provision subject projection Soul");
}

fn project(runtime: &MemoryRuntime) -> bm_sdk::MemoryProjectionOutput {
    runtime
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Keyword("release".to_string())],
            user_query: "What is the shared release train called?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection")
}

fn current_recall(runtime: &MemoryRuntime) -> bm_sdk::MemoryRecallReport {
    runtime
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Keyword("release".to_string())],
            query: "What is the shared release train called?".to_string(),
            limit: 10,
            tool_registry_refs: Vec::new(),
        })
        .expect("current shared-fact recall")
}

fn assert_long_term_owner_exact_zero(
    recall: &bm_sdk::MemoryRecallReport,
    owner_id: &str,
    content_sentinel: &str,
    evidence_sentinel: &str,
) {
    let owner_ref = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id);
    let candidate_id = governed_memory_recall_candidate_id(&owner_ref);
    for candidates in [
        &recall.source_candidate_ids,
        &recall.facet_index_report.exact_facet_candidate_ids,
        &recall.facet_index_report.expanded_facet_candidate_ids,
        &recall.coverage_selection_report.selected_candidate_ids,
        &recall.graph_rerank.candidate_ids,
        &recall.graph_rerank.expanded_candidate_ids,
        &recall.graph_rerank.reranked_candidate_ids,
        &recall.delivery_report.selected_candidate_ids,
    ] {
        assert!(!candidates.contains(&candidate_id), "{recall:#?}");
    }
    assert!(!recall
        .rank_fusion_report
        .candidate_reports
        .iter()
        .any(|candidate| candidate.candidate_id == candidate_id));
    assert!(!recall
        .graph_candidate_evidence_ref_index
        .iter()
        .any(|entry| entry.candidate_id == candidate_id));
    assert!(!recall
        .compact_graph
        .nodes
        .iter()
        .any(|node| node.node_id == candidate_id));
    let safe_report = format!("{recall:#?}");
    assert!(!safe_report.contains(content_sentinel), "{safe_report}");
    assert!(!safe_report.contains(evidence_sentinel), "{safe_report}");
    assert!(!safe_report.contains(owner_id), "{safe_report}");
    assert!(!safe_report.contains(&candidate_id), "{safe_report}");
}

#[test]
fn one_shared_fact_can_produce_distinct_subject_projections() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let registry = two_agent_registry();
    let subject_a = default_agent_subject_id("agent-a");
    let subject_b = default_agent_subject_id("agent-b");
    let runtime_a = runtime_for_subject(platform.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(platform.clone(), registry, "agent-b");
    provision_subject_projection_soul(&runtime_a, "AGENT-A-DIRECT-ENGINEERING-PERSONA");
    provision_subject_projection_soul(&runtime_b, "AGENT-B-CAUTIOUS-REVIEW-PERSONA");
    let write = runtime_a
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Fact,
                    topic: "shared_release_train".to_string(),
                    content: SHARED_FACT.to_string(),
                    keywords: vec!["release".to_string(), "copper".to_string()],
                    privacy: MemoryPrivacyClass::PublicRuntime,
                    source_chat_id: Some("shared-chat".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["shared-chat:turn-1".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(1_800_000_000),
                    source_revision: Some(1),
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("write shared fact");
    assert!(write.accepted, "{write:#?}");
    assert_eq!(write.changed, 1, "{write:#?}");
    let shared_records = platform
        .replay_harness()
        .memory_space_long_term_memory_read_store("space:owner-shared")
        .expect("shared store")
        .list(8)
        .expect("shared records");
    assert_eq!(shared_records.len(), 1, "{shared_records:#?}");
    let owner_id = shared_records[0].id.clone();
    let projection_a = project(&runtime_a);
    let projection_b = project(&runtime_b);
    assert!(
        projection_a
            .report()
            .shared_fact_projection()
            .contains(SHARED_FACT),
        "agent-a did not receive canonical shared fact: {}",
        projection_a.report().shared_fact_projection()
    );
    assert!(
        projection_b
            .report()
            .shared_fact_projection()
            .contains(SHARED_FACT),
        "agent-b did not receive canonical shared fact: {}",
        projection_b.report().shared_fact_projection()
    );
    assert_eq!(
        projection_a.report().shared_fact_projection(),
        projection_b.report().shared_fact_projection(),
        "both subjects must project the same canonical shared owner"
    );

    let prompt_a = projection_a.provider_payload().system_memory_block();
    let prompt_b = projection_b.provider_payload().system_memory_block();
    assert!(
        prompt_a.contains("AGENT-A-DIRECT-ENGINEERING-PERSONA"),
        "{prompt_a}"
    );
    assert!(
        !prompt_a.contains("AGENT-B-CAUTIOUS-REVIEW-PERSONA"),
        "{prompt_a}"
    );
    assert!(
        prompt_b.contains("AGENT-B-CAUTIOUS-REVIEW-PERSONA"),
        "{prompt_b}"
    );
    assert!(
        !prompt_b.contains("AGENT-A-DIRECT-ENGINEERING-PERSONA"),
        "{prompt_b}"
    );
    assert_ne!(
        prompt_a, prompt_b,
        "subject projections must remain persona-specific"
    );

    runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(owner_id.clone()),
                source_scope: LongTermMemorySourceScope::World,
                subject_visibility: MemorySubjectVisibilityPolicy::HiddenFromSubjects(vec![
                    subject_b.clone(),
                ]),
            },
            reason: "psv1 exact subject visibility".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("restrict shared owner by excluding agent-b");

    assert!(project(&runtime_a)
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));
    let denied_projection = project(&runtime_b);
    assert!(!denied_projection
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));
    assert!(!denied_projection
        .provider_payload()
        .system_memory_block()
        .contains(SHARED_FACT));

    let denied_recall = current_recall(&runtime_b);
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.clone());
    let candidate_id = governed_memory_recall_candidate_id(&owner_ref);
    assert!(!denied_recall
        .working
        .long_term_memory_text
        .as_deref()
        .is_some_and(|text| text.contains(SHARED_FACT)));
    assert!(!denied_recall
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|capsule| capsule.content.contains(SHARED_FACT)));
    for candidates in [
        &denied_recall.source_candidate_ids,
        &denied_recall.facet_index_report.exact_facet_candidate_ids,
        &denied_recall
            .facet_index_report
            .expanded_facet_candidate_ids,
        &denied_recall.graph_rerank.reranked_candidate_ids,
        &denied_recall.delivery_report.selected_candidate_ids,
    ] {
        assert!(!candidates.contains(&candidate_id));
    }
    assert_long_term_owner_exact_zero(&denied_recall, &owner_id, SHARED_FACT, "shared-chat:turn-1");
    let denied_detail = runtime_b
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(owner_id.clone()),
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("known-id detail must fail closed for denied subject");
    assert!(denied_detail.record.is_none());
    assert!(denied_detail.revisions.is_empty(), "{denied_detail:#?}");
    assert!(denied_detail.tombstone.is_none(), "{denied_detail:#?}");
    assert!(
        denied_detail.transcript_refs.is_empty(),
        "{denied_detail:#?}"
    );
    let safe_detail = format!("{denied_detail:#?}");
    assert!(!safe_detail.contains(&owner_id), "{safe_detail}");
    assert!(!safe_detail.contains("shared-chat:turn-1"), "{safe_detail}");

    let hidden_transition = platform
        .replay_harness()
        .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .expect("read visibility control revisions")
        .into_iter()
        .map(|document| {
            serde_json::from_value::<LongTermMemoryControlRevision>(document.value)
                .expect("typed visibility control revision")
        })
        .find(|revision| {
            revision.operation == LongTermControlOperation::ChangeScope
                && revision.transition.predecessor.owner_ref == owner_ref
        })
        .expect("HiddenFromSubjects transition");
    let predecessor_as_of = hidden_transition
        .transition
        .terminated_at
        .checked_sub(1)
        .expect("positive predecessor interval");
    let historical_for_b = runtime_b
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: predecessor_as_of,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("release".to_string())],
            query: "What is the shared release train called?".to_string(),
            limit: 10,
            tool_registry_refs: Vec::new(),
        })
        .expect("agent-b historical recall respects the current restriction");
    assert_long_term_owner_exact_zero(
        &historical_for_b,
        &owner_id,
        SHARED_FACT,
        "shared-chat:turn-1",
    );

    runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(owner_id.clone()),
                source_scope: LongTermMemorySourceScope::World,
                subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                    subject_a.clone(),
                    default_agent_subject_id("agent-c"),
                ]),
            },
            reason: "psv1 restrict to fixed A and C".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("restrict shared owner to A and C");
    assert!(project(&runtime_a)
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));
    assert!(!project(&runtime_b)
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));
    let hidden_denied = current_recall(&runtime_b);
    assert_long_term_owner_exact_zero(&hidden_denied, &owner_id, SHARED_FACT, "shared-chat:turn-1");
    let runtime_c = runtime_for_subject(platform.clone(), two_agent_registry(), "agent-c");
    assert!(
        project(&runtime_c)
            .report()
            .shared_fact_projection()
            .contains(SHARED_FACT),
        "OnlySubjects([a,c]) must remain visible to distinct subject c"
    );

    let hidden_successor_transition = platform
        .replay_harness()
        .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .expect("read HiddenFromSubjects successor transition")
        .into_iter()
        .map(|document| {
            serde_json::from_value::<LongTermMemoryControlRevision>(document.value)
                .expect("typed visibility transition")
        })
        .find(|revision| {
            revision.operation == LongTermControlOperation::ChangeScope
                && revision.transition.predecessor.owner_ref == owner_ref
                && revision.transition.predecessor.owner_revision == 2
        })
        .expect("revision-2 HiddenFromSubjects transition");
    let hidden_as_of = hidden_successor_transition
        .transition
        .terminated_at
        .checked_sub(1)
        .expect("positive HiddenFromSubjects interval");
    let historical_hidden_for_b = runtime_b
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: hidden_as_of,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("release".to_string())],
            query: "What is the shared release train called?".to_string(),
            limit: 10,
            tool_registry_refs: Vec::new(),
        })
        .expect("agent-b historical revision-2 recall");
    assert_long_term_owner_exact_zero(
        &historical_hidden_for_b,
        &owner_id,
        SHARED_FACT,
        "shared-chat:turn-1",
    );

    let registry_without_b =
        SubjectRegistry::single_agent_default("owner-shared", "agent-a").expect("registry-a");
    // A stale registry must be refused at mount, before it can read any owner.
    let incomplete = MemoryRuntime::builder()
        .identity(runtime_a.identity().clone())
        .scope(runtime_a.scope().clone())
        .store(platform.clone())
        .subject_registry(registry_without_b)
        .build()
        .err()
        .expect("unknown persisted subjects cannot be dropped by remounting");
    assert_eq!(incomplete.stage(), "subject_authority");

    let unknown_subject_error = runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(shared_records[0].id.clone()),
                source_scope: LongTermMemorySourceScope::World,
                subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                    "agent:missing".to_string(),
                ]),
            },
            reason: "unknown subject must fail closed".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect_err("policy subject must exist in SubjectRegistry");
    assert_eq!(
        unknown_subject_error.stage(),
        "long_term_subject_visibility"
    );
    assert!(!project(&runtime_b)
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));

    let rejected = runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(owner_id.clone()),
                source_scope: LongTermMemorySourceScope::World,
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            },
            reason: "attempt expansion without publication approval".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("visibility expansion decision");
    assert!(!rejected.accepted);
    assert!(rejected.affected_records.is_empty());
    assert!(!project(&runtime_b)
        .report()
        .shared_fact_projection()
        .contains(SHARED_FACT));
    let historical_after_rejection = runtime_b
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: hidden_as_of,
            },
            structured_query_facets: vec![QueryFacetInput::Keyword("release".to_string())],
            query: "What is the shared release train called?".to_string(),
            limit: 10,
            tool_registry_refs: Vec::new(),
        })
        .expect("revision-2 remains restricted after rejection");
    assert_long_term_owner_exact_zero(
        &historical_after_rejection,
        &owner_id,
        SHARED_FACT,
        "shared-chat:turn-1",
    );
}

#[test]
fn restricted_supersede_inherits_policy_and_never_opens_the_successor_to_other_subjects() {
    let platform = empty_store_platform(support::host_test_profile());
    let registry = two_agent_registry();
    let subject_a = default_agent_subject_id("agent-a");
    let runtime_a = runtime_for_subject(platform.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject(platform.clone(), registry, "agent-b");
    runtime_a
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Fact,
                    topic: "restricted_supersede_predecessor".to_string(),
                    content: "Restricted release predecessor.".to_string(),
                    keywords: vec!["release".to_string()],
                    privacy: MemoryPrivacyClass::PublicRuntime,
                    source_chat_id: Some("shared-chat".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec!["psv1:supersede-private-evidence".to_string()],
                    canonical_entities: Vec::new(),
                    evidence_count: Some(1),
                    observed_at: Some(1_800_000_000),
                    source_revision: Some(1),
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("seed restricted predecessor");
    let predecessor = platform
        .replay_harness()
        .memory_space_long_term_memory_read_store("space:owner-shared")
        .expect("shared store")
        .list(8)
        .expect("shared owners")
        .into_iter()
        .find(|entry| entry.topic == "restricted_supersede_predecessor")
        .expect("restricted predecessor");
    runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(predecessor.id.clone()),
                source_scope: predecessor.source_scope,
                subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                    subject_a.clone()
                ]),
            },
            reason: "restrict predecessor before supersede".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("restrict predecessor");
    let replacement = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "restricted_supersede_successor".to_string(),
        content: SUPERSEDE_SENTINEL.to_string(),
        keywords: vec!["release".to_string()],
        privacy: MemoryPrivacyClass::PublicRuntime,
        source_chat_id: Some("shared-chat".to_string()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![subject_a]),
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["psv1:supersede-private-evidence".to_string()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(1_800_000_001),
        source_revision: Some(2),
        governed_evidence_refs: Vec::new(),
    };
    let successor_id = replacement.stable_id().expect("successor id");
    let mut disjoint = replacement.clone();
    disjoint.subject_visibility =
        MemorySubjectVisibilityPolicy::OnlySubjects(vec![default_agent_subject_id("agent-b")]);
    for dry_run in [true, false] {
        let rejected = runtime_a
            .mutate_long_term_memory(MemoryLongTermMutationRequest {
                operation: MemoryLongTermMutation::Supersede {
                    target: MemoryLongTermTarget::RecordId(predecessor.id.clone()),
                    replacement: disjoint.clone(),
                },
                reason: "disjoint evidence has no authorized recipient".to_string(),
                dry_run,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .expect("disjoint supersede decision");
        assert!(!rejected.accepted);
        assert!(rejected.affected_records.is_empty());
        assert!(platform
            .replay_harness()
            .memory_space_long_term_memory_read_store("space:owner-shared")
            .expect("shared store")
            .get(&successor_id)
            .unwrap()
            .is_none());
    }
    let supersede = runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::Supersede {
                target: MemoryLongTermTarget::RecordId(predecessor.id.clone()),
                replacement,
            },
            reason: "supersede must retain the exact visibility policy".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("supersede restricted owner");
    assert!(supersede.accepted, "{supersede:#?}");
    assert_eq!(
        supersede.projection_impact.subject_visibility,
        Some(MemorySubjectVisibilityPolicy::OnlySubjects(vec![
            default_agent_subject_id("agent-a")
        ]))
    );
    let successor = platform
        .replay_harness()
        .memory_space_long_term_memory_read_store("space:owner-shared")
        .expect("shared store")
        .get(&successor_id)
        .expect("successor read")
        .expect("successor owner");
    assert_eq!(successor.owner_revision, 1);
    assert_eq!(
        successor.subject_visibility,
        MemorySubjectVisibilityPolicy::OnlySubjects(vec![default_agent_subject_id("agent-a")])
    );
    assert!(current_recall(&runtime_a)
        .delivery_report
        .rendered_capsules
        .iter()
        .any(|capsule| capsule.content.contains(SUPERSEDE_SENTINEL)));
    assert_long_term_owner_exact_zero(
        &current_recall(&runtime_b),
        &successor_id,
        SUPERSEDE_SENTINEL,
        "psv1:supersede-private-evidence",
    );
    let denied_predecessor_detail = runtime_b
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(predecessor.id.clone()),
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("restricted terminal predecessor detail must fail closed");
    assert!(denied_predecessor_detail.record.is_none());
    assert!(denied_predecessor_detail.revisions.is_empty());
    assert!(denied_predecessor_detail.tombstone.is_none());
    assert!(denied_predecessor_detail.transcript_refs.is_empty());
    let safe_detail = format!("{denied_predecessor_detail:#?}");
    assert!(!safe_detail.contains(&predecessor.id), "{safe_detail}");
    assert!(!safe_detail.contains("psv1:supersede-private-evidence"));
    let allowed_predecessor_detail = runtime_a
        .get_long_term_memory(MemoryLongTermDetailRequest {
            target: MemoryLongTermTarget::RecordId(predecessor.id.clone()),
            view: MemoryLongTermControlView::HostUi,
        })
        .expect("authorized subject retains terminal governance detail");
    assert!(allowed_predecessor_detail.record.is_none());
    assert!(!allowed_predecessor_detail.revisions.is_empty());
    assert_eq!(
        allowed_predecessor_detail
            .tombstone
            .as_ref()
            .expect("authorized terminal tombstone")
            .subject_visibility,
        MemorySubjectVisibilityPolicy::OnlySubjects(vec![default_agent_subject_id("agent-a")])
    );
}

#[test]
fn restricted_subject_is_exact_zero_for_facet_only_hit_and_audit_is_safe() {
    let platform = empty_store_platform(support::host_test_profile());
    let registry = two_agent_registry();
    let subject_a = default_agent_subject_id("agent-a");
    let audit_sink = RecordingAuditSink::default();
    let runtime_a = runtime_for_subject(platform.clone(), registry.clone(), "agent-a");
    let runtime_b = runtime_for_subject_with_audit(
        platform.clone(),
        registry,
        "agent-b",
        Arc::new(audit_sink.clone()),
    );
    let source_ref = "turn:psv1-facet-only-private-evidence";
    let entity_key = CanonicalEntityKey {
        kind: CanonicalEntityKind::Repository,
        canonical_id: "psv1-facet-owner".to_string(),
    };
    runtime_a
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Fact,
                    topic: "opaque_navigation_note".to_string(),
                    content: format!("{FACET_ONLY_SENTINEL} remains governed."),
                    keywords: vec!["opaque".to_string(), "navigation".to_string()],
                    privacy: MemoryPrivacyClass::PublicRuntime,
                    source_chat_id: Some("shared-chat".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec![source_ref.to_string()],
                    canonical_entities: vec![CanonicalEntityRef {
                        key: entity_key.clone(),
                        display_label: Some("PSV1 facet owner".to_string()),
                        aliases: Vec::new(),
                        evidence_refs: vec![canonical_evidence_ref_from_source(source_ref)
                            .expect("canonical evidence")],
                    }],
                    evidence_count: Some(1),
                    observed_at: Some(1_800_000_000),
                    source_revision: Some(1),
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("write facet-only owner");
    let owner = platform
        .replay_harness()
        .memory_space_long_term_memory_read_store("space:owner-shared")
        .expect("shared store")
        .list(8)
        .expect("shared owners")
        .into_iter()
        .find(|entry| entry.topic == "opaque_navigation_note")
        .expect("facet-only owner");
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner.id.clone());
    let candidate_id = governed_memory_recall_candidate_id(&owner_ref);
    let lexical_query = "meteorological disjunction";
    let allowed = runtime_a
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Entity(entity_key.clone())],
            query: lexical_query.to_string(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("authorized facet-only recall");
    assert_eq!(
        allowed.facet_index_report.exact_facet_candidate_ids,
        vec![candidate_id.clone()]
    );

    runtime_a
        .mutate_long_term_memory(MemoryLongTermMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(owner.id.clone()),
                source_scope: owner.source_scope,
                subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![subject_a]),
            },
            reason: "facet-only visibility must fail closed".to_string(),
            dry_run: false,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .expect("restrict facet-only owner");

    let denied = runtime_b
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: vec![QueryFacetInput::Entity(entity_key)],
            query: lexical_query.to_string(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .expect("denied facet-only recall");
    for candidates in [
        &denied.source_candidate_ids,
        &denied.facet_index_report.exact_facet_candidate_ids,
        &denied.facet_index_report.expanded_facet_candidate_ids,
        &denied.coverage_selection_report.selected_candidate_ids,
        &denied.graph_rerank.candidate_ids,
        &denied.graph_rerank.expanded_candidate_ids,
        &denied.graph_rerank.reranked_candidate_ids,
        &denied.delivery_report.selected_candidate_ids,
    ] {
        assert!(!candidates.contains(&candidate_id), "{denied:#?}");
    }
    assert!(
        denied.facet_index_report.manifest_integrity_verified,
        "visibility denial is not facet corruption: {denied:#?}"
    );
    assert!(!denied
        .facet_index_report
        .failures
        .iter()
        .any(|failure| failure == "memory_facet_owner_record_unavailable"));
    assert!(!denied
        .rank_fusion_report
        .candidate_reports
        .iter()
        .any(|candidate| candidate.candidate_id == candidate_id));
    assert!(!format!("{denied:#?}").contains(FACET_ONLY_SENTINEL));
    assert!(!format!("{denied:#?}").contains(source_ref));

    let visibility_audits = audit_sink
        .events()
        .into_iter()
        .filter(|event| event.operation == "memory_recall.subject_visibility")
        .collect::<Vec<_>>();
    assert!(!visibility_audits.is_empty());
    for event in visibility_audits {
        assert!(!event.allowed);
        assert_eq!(event.reason, "subject_visibility_blocked");
        let safe_event = format!("{event:#?}");
        for secret in [
            FACET_ONLY_SENTINEL,
            source_ref,
            owner.id.as_str(),
            candidate_id.as_str(),
        ] {
            assert!(!safe_event.contains(secret), "unsafe audit: {safe_event}");
        }
    }
}

#[test]
fn partial_founding_charter_preserves_character_without_display_fallback() {
    let runtime = runtime_for_subject(
        empty_store_platform(support::host_test_profile()),
        two_agent_registry(),
        "agent-a",
    );
    runtime
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "partial-charter-projection".into(),
            human_actor_subject_id: primary_human_subject_id("owner-shared"),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    character_tendencies: vec!["synthetic-curious-character".into()],
                    ..Default::default()
                }
                .canonicalize()
                .expect("partial charter"),
            ),
            source_asserted_at: Some(1_700_000_000),
        })
        .expect("provision partial charter");
    let output = project(&runtime);
    assert!(output
        .provider_payload()
        .system_memory_block()
        .contains("synthetic-curious-character"));
    assert!(!output
        .provider_payload()
        .system_memory_block()
        .contains("Reply stance: ## Self-Authored Core"));
    assert!(!output
        .provider_payload()
        .system_memory_block()
        .contains("Reply stance: This is"));
}
