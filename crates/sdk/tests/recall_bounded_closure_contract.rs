#![cfg(feature = "nonproduction-replay-harness")]

mod support;

use bm_core::memory::governed_memory_recall_candidate_id;
#[cfg(feature = "sqlite-store")]
use bm_core::memory::{memory_graph_recall_index_key, MEMORY_GRAPH_INDEX_NAMESPACE};
use bm_sdk::{
    default_agent_subject_id, EvidenceBacklink, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance, MemoryEvidenceAuthority,
    MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphNode, MemoryGraphNodeKind, MemoryPrivacyClass,
    MemoryRecallRequest, MemoryRecallTemporalOperation, MemorySubjectVisibilityPolicy,
    MemoryWriteRequest, ParsedLongTermMemoryExtraction, TemporalMemoryGraphNodeOwnerRef,
    TemporalMemoryGraphWriteRequest, TemporalValidity,
};
#[cfg(feature = "sqlite-store")]
use bm_sdk::{
    MemoryProjectionRequest, PressureLevel, ProceduralProjectionBindingV1, ProfileId,
    RuntimeLifecycleModeInput,
};
use support::{empty_store_platform, test_runtime_with_scope_and_subject};

#[cfg(feature = "sqlite-store")]
use support::host_embedded_profile;

#[cfg(feature = "sqlite-store")]
struct TempSqliteDb {
    path: std::path::PathBuf,
}

#[cfg(feature = "sqlite-store")]
impl TempSqliteDb {
    fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "bm-{prefix}-{}-{nanos}.sqlite3",
            std::process::id()
        ));
        Self { path }
    }
}

#[cfg(feature = "sqlite-store")]
impl Drop for TempSqliteDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let base = self.path.to_string_lossy();
        let _ = std::fs::remove_file(format!("{base}-wal"));
        let _ = std::fs::remove_file(format!("{base}-shm"));
    }
}

fn draft_with_keywords(
    topic: &str,
    content: &str,
    keywords: &[&str],
    citation: &str,
) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.to_string(),
        content: content.to_string(),
        keywords: keywords.iter().map(|s| (*s).to_string()).collect(),
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-bounded".to_string()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![citation.to_string()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(1_800_000_000),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    }
}

fn seed_in_batches(runtime: &bm_sdk::MemoryRuntime, drafts: Vec<LongTermMemoryDraft>) {
    for chunk in drafts.chunks(8) {
        let report = runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: chunk.to_vec(),
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("seed long-term batch");
        assert!(report.accepted, "batch rejected: {report:?}");
    }
}

fn ltm_candidate_id(owner_id: &str) -> String {
    governed_memory_recall_candidate_id(&GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::LongTerm,
        owner_id,
    ))
}

#[cfg(feature = "sqlite-store")]
#[test]
fn recall_and_project_truncate_cleanly_above_validity_join_budget() {
    use bm_core::memory::canonical_recall_evidence_group;
    use bm_sdk::{
        governed_evidence_document_content_digest, GovernedEvidenceDocumentChunk,
        GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentSourceKind,
        MemoryEvidenceDocumentMutation, NonproductionRuntimeBudgetLimits,
    };

    let profile = host_embedded_profile();
    let db = TempSqliteDb::new("bounded-closure");
    let mut facet_budget = empty_store_platform(profile)
        .runtime_budget()
        .facet_recall_budget;
    facet_budget.max_facet_index_docs_read = 76;
    let limits = NonproductionRuntimeBudgetLimits::new()
        .try_with_facet_recall_budget(facet_budget)
        .expect("facet read limit");
    let platform = bm_sdk::MemoryStoreHandle::open_for_nonproduction_harness(
        bm_sdk::StoreBackendConfig::sqlite(&db.path, profile)
            .expect("sqlite config")
            .with_nonproduction_runtime_budget_limits(limits),
    )
    .expect("sqlite store");
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-bounded",
        &default_agent_subject_id("agent-main"),
    );
    let join_budget = runtime
        .runtime_budget()
        .governed_state_budget
        .max_validity_joins;
    assert_eq!(join_budget, 64);

    let mut drafts = (0..75)
        .map(|i| {
            draft_with_keywords(
                &format!("t-{i}"),
                &format!("Item {i} anchorterm."),
                &["anchorterm"],
                &format!("external_eval:bg-{i}"),
            )
        })
        .collect::<Vec<_>>();
    let target = draft_with_keywords(
        "rare high signal target",
        "Specific rare match combining anchorterm and focusmatch.",
        &["anchorterm", "focusmatch"],
        "external_eval:rare-target",
    );
    let neighbor = draft_with_keywords(
        "rare target neighbor",
        "Corroborating neighbor linked from rare target.",
        &["corroboration"],
        "external_eval:rare-neighbor",
    );
    let target_owner_id = target.stable_id().expect("target stable id");
    let neighbor_owner_id = neighbor.stable_id().expect("neighbor stable id");
    drafts.push(target);
    drafts.push(neighbor);
    seed_in_batches(&runtime, drafts);

    let gw = runtime
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".to_string(),
            nodes: vec![
                MemoryGraphNode {
                    node_id: target_owner_id.clone(),
                    kind: MemoryGraphNodeKind::MemoryRecord,
                    label: "rare target".to_string(),
                    evidence_refs: vec!["external_eval:rare-target".to_string()],
                },
                MemoryGraphNode {
                    node_id: neighbor_owner_id.clone(),
                    kind: MemoryGraphNodeKind::MemoryRecord,
                    label: "rare neighbor".to_string(),
                    evidence_refs: vec!["external_eval:rare-neighbor".to_string()],
                },
            ],
            node_owners: vec![
                TemporalMemoryGraphNodeOwnerRef {
                    node_id: target_owner_id.clone(),
                    owner_ref: GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        target_owner_id.clone(),
                    ),
                },
                TemporalMemoryGraphNodeOwnerRef {
                    node_id: neighbor_owner_id.clone(),
                    owner_ref: GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        neighbor_owner_id.clone(),
                    ),
                },
            ],
            edges: vec![MemoryGraphEdge {
                edge_id: "edge-rare-target-neighbor".to_string(),
                kind: MemoryGraphEdgeKind::Supports,
                from_node_id: target_owner_id.clone(),
                to_node_id: neighbor_owner_id.clone(),
                validity: TemporalValidity {
                    valid_from: 1_800_000_000,
                    valid_until: None,
                    observed_at: 1_800_000_000,
                    superseded_by: None,
                },
                evidence_refs: vec!["external_eval:rare-neighbor".to_string()],
            }],
            backlinks: vec![
                EvidenceBacklink {
                    source_kind: "long_term_memory".to_string(),
                    source_id: "external_eval:rare-target".to_string(),
                    fingerprint: "fp-rare-target".to_string(),
                },
                EvidenceBacklink {
                    source_kind: "long_term_memory".to_string(),
                    source_id: "external_eval:rare-neighbor".to_string(),
                    fingerprint: "fp-rare-neighbor".to_string(),
                },
            ],
        })
        .expect("write bounded-closure graph");
    assert!(gw.accepted, "{:?}", gw.gate_failures);

    let evidence_id = "evidence:focusmatch";
    let source_locator = "opaque://sdk-contract/focusmatch";
    let evidence_group = canonical_recall_evidence_group(evidence_id);
    let body = "Independent focusmatch corroboration.";
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:contract".to_string(),
        ordinal: 0,
        body: body.to_string(),
    }];
    let content_digest = governed_evidence_document_content_digest(
        source_locator,
        &evidence_group,
        None,
        body,
        &chunks,
    );
    let evidence_write = runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(GovernedEvidenceDocumentDraft {
                    memory_space_id: bm_sdk::default_memory_space_id("owner-default"),
                    mounted_subject_id: default_agent_subject_id("agent-main"),
                    document_id: evidence_id.to_string(),
                    scope: Default::default(),
                    collection_id: None,
                    logical_document_id: None,
                    part_index: None,
                    part_count: None,
                    valid_from: None,
                    valid_until: None,
                    source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
                    source_locator: source_locator.to_string(),
                    canonical_evidence_group: evidence_group,
                    evidence_family_group: None,
                    source_revision: 1,
                    body: body.to_string(),
                    content_digest,
                    chunks,
                    authority: MemoryEvidenceAuthority::WorldObservation,
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    observed_at: 1_800_000_000,
                }),
            }],
        })
        .expect("seed separate evidence owner");
    assert!(evidence_write.accepted, "{evidence_write:?}");

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "anchorterm focusmatch".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("recall must truncate cleanly above max_validity_joins");
    assert!(
        recall.facet_index_report.used,
        "{:?}",
        recall.facet_index_report
    );
    assert!(recall.facet_index_report.manifest_integrity_verified);
    assert!(
        recall
            .facet_index_report
            .failures
            .iter()
            .any(|reason| reason == "memory_facet_long_term_join_budget_truncated"),
        "{:?}",
        recall.facet_index_report
    );
    assert_eq!(recall.facet_index_report.owner_key_lookup_count, 49);
    assert!(recall
        .facet_index_report
        .exact_facet_candidate_ids
        .contains(&governed_memory_recall_candidate_id(
            &GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, evidence_id),
        )));
    assert!(recall
        .delivery_report
        .selected_candidate_ids
        .contains(&ltm_candidate_id(&target_owner_id)));
    assert!(recall.graph_index_report.used);
    assert!(!recall.graph_index_report.maintenance_required);
    assert_eq!(
        recall
            .graph_index_report
            .budget_deferred_source_anchor_count,
        0
    );
    assert_eq!(recall.graph_index_report.filtered_node_count, 3);

    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "anchorterm focusmatch".to_string(),
            system_max_len: 2048,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project must truncate cleanly above max_validity_joins");
    assert!(projection
        .provider_payload()
        .system_memory_block()
        .contains("focusmatch"));
}

#[test]
fn graph_recall_closure_loads_only_selected_anchor_neighborhood() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-bounded",
        &default_agent_subject_id("agent-main"),
    );

    let alpha_1 = draft_with_keywords(
        "alpha anchor",
        "Alpha deployment checklist item one.",
        &["alphacheck"],
        "external_eval:alpha-1",
    );
    let alpha_2 = draft_with_keywords(
        "alpha neighbor",
        "Follow-up verification step two for deployment.",
        &["followupstep"],
        "external_eval:alpha-2",
    );
    let alpha_1_id = alpha_1.stable_id().unwrap();
    let alpha_2_id = alpha_2.stable_id().unwrap();

    let mut all_drafts = vec![alpha_1, alpha_2];
    let mut beta_ids = Vec::new();
    for i in 0..20 {
        let beta = draft_with_keywords(
            &format!("beta item {i}"),
            &format!("Unrelated beta cluster node {i}."),
            &["betacluster"],
            &format!("external_eval:beta-{i}"),
        );
        beta_ids.push(beta.stable_id().unwrap());
        all_drafts.push(beta);
    }
    seed_in_batches(&runtime, all_drafts);

    let mut nodes = vec![
        MemoryGraphNode {
            node_id: alpha_1_id.clone(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "alpha 1".to_string(),
            evidence_refs: vec!["external_eval:alpha-1".to_string()],
        },
        MemoryGraphNode {
            node_id: alpha_2_id.clone(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "alpha 2".to_string(),
            evidence_refs: vec!["external_eval:alpha-2".to_string()],
        },
    ];
    let mut node_owners = vec![
        TemporalMemoryGraphNodeOwnerRef {
            node_id: alpha_1_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::LongTerm,
                alpha_1_id.clone(),
            ),
        },
        TemporalMemoryGraphNodeOwnerRef {
            node_id: alpha_2_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::LongTerm,
                alpha_2_id.clone(),
            ),
        },
    ];
    let mut backlinks = vec![
        EvidenceBacklink {
            source_kind: "long_term_memory".to_string(),
            source_id: "external_eval:alpha-1".to_string(),
            fingerprint: "fp-alpha-1".to_string(),
        },
        EvidenceBacklink {
            source_kind: "long_term_memory".to_string(),
            source_id: "external_eval:alpha-2".to_string(),
            fingerprint: "fp-alpha-2".to_string(),
        },
    ];
    let mut edges = vec![MemoryGraphEdge {
        edge_id: "edge-alpha".to_string(),
        kind: MemoryGraphEdgeKind::Supports,
        from_node_id: alpha_1_id.clone(),
        to_node_id: alpha_2_id.clone(),
        validity: TemporalValidity {
            valid_from: 1_800_000_000,
            valid_until: None,
            observed_at: 1_800_000_000,
            superseded_by: None,
        },
        evidence_refs: vec!["external_eval:alpha-2".to_string()],
    }];

    for (i, beta_id) in beta_ids.iter().enumerate() {
        let cit = format!("external_eval:beta-{i}");
        nodes.push(MemoryGraphNode {
            node_id: beta_id.clone(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: format!("beta {i}"),
            evidence_refs: vec![cit.clone()],
        });
        node_owners.push(TemporalMemoryGraphNodeOwnerRef {
            node_id: beta_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::LongTerm,
                beta_id.clone(),
            ),
        });
        backlinks.push(EvidenceBacklink {
            source_kind: "long_term_memory".to_string(),
            source_id: cit.clone(),
            fingerprint: format!("fp-beta-{i}"),
        });
        if i > 0 {
            edges.push(MemoryGraphEdge {
                edge_id: format!("edge-beta-{i}"),
                kind: MemoryGraphEdgeKind::Supports,
                from_node_id: beta_ids[i - 1].clone(),
                to_node_id: beta_id.clone(),
                validity: TemporalValidity {
                    valid_from: 1_800_000_000,
                    valid_until: None,
                    observed_at: 1_800_000_000,
                    superseded_by: None,
                },
                evidence_refs: vec![cit],
            });
        }
    }

    let gw = runtime
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".to_string(),
            nodes,
            node_owners,
            edges,
            backlinks,
        })
        .expect("write disconnected graph components");
    assert!(gw.accepted, "{:?}", gw.gate_failures);

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "alphacheck".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("bounded anchor neighborhood recall");
    assert!(recall.graph_index_report.used);
    assert!(!recall.graph_index_report.maintenance_required);
    assert_eq!(recall.graph_index_report.filtered_node_count, 2);
    assert!(recall
        .graph_rerank
        .expanded_candidate_ids
        .contains(&ltm_candidate_id(&alpha_2_id)));
    for beta_id in &beta_ids {
        assert!(!recall
            .graph_rerank
            .expanded_candidate_ids
            .contains(&ltm_candidate_id(beta_id)));
    }
}

#[test]
fn natural_language_question_hits_long_term_source_recall() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-bounded",
        &default_agent_subject_id("agent-main"),
    );

    let target = draft_with_keywords(
        "support group visit",
        "Caroline attended the LGBTQ support group on 7 May 2023.",
        &["caroline", "lgbtq", "support", "group"],
        "external_eval:D1:3",
    );
    let target_cand = ltm_candidate_id(&target.stable_id().unwrap());
    let distractor = draft_with_keywords(
        "grocery trip",
        "Bought apples and coffee beans on Tuesday.",
        &["apples", "coffee", "tuesday"],
        "external_eval:D1:4",
    );
    seed_in_batches(&runtime, vec![distractor, target]);

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "When did Caroline go to the LGBTQ support group?".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("natural language source recall");
    assert!(
        recall.source_candidate_ids.contains(&target_cand),
        "expected {target_cand} in source_candidate_ids={:?}",
        recall.source_candidate_ids
    );
}

#[cfg(feature = "sqlite-store")]
fn build_chain_graph_request(chains: &[(&[String], &str)]) -> TemporalMemoryGraphWriteRequest {
    let mut nodes = Vec::new();
    let mut node_owners = Vec::new();
    let mut edges = Vec::new();
    let mut backlinks = Vec::new();
    for (chain_idx, (ids, tag)) in chains.iter().enumerate() {
        for (idx, id) in ids.iter().enumerate() {
            let cit = format!("external_eval:{tag}-{chain_idx}-{idx}");
            nodes.push(MemoryGraphNode {
                node_id: id.clone(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: format!("{tag} {idx}"),
                evidence_refs: vec![cit.clone()],
            });
            node_owners.push(TemporalMemoryGraphNodeOwnerRef {
                node_id: id.clone(),
                owner_ref: GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    id.clone(),
                ),
            });
            backlinks.push(EvidenceBacklink {
                source_kind: "long_term_memory".to_string(),
                source_id: cit.clone(),
                fingerprint: format!("fp-{tag}-{chain_idx}-{idx}"),
            });
            if idx > 0 {
                edges.push(MemoryGraphEdge {
                    edge_id: format!("edge-{tag}-{chain_idx}-{idx}"),
                    kind: MemoryGraphEdgeKind::Supports,
                    from_node_id: ids[idx - 1].clone(),
                    to_node_id: id.clone(),
                    validity: TemporalValidity {
                        valid_from: 1_800_000_000,
                        valid_until: None,
                        observed_at: 1_800_000_000,
                        superseded_by: None,
                    },
                    evidence_refs: vec![cit],
                });
            }
        }
    }
    TemporalMemoryGraphWriteRequest {
        operation: "memory_graph.write".to_string(),
        nodes,
        node_owners,
        edges,
        backlinks,
    }
}

#[cfg(feature = "sqlite-store")]
fn open_sqlite_runtime(db: &TempSqliteDb, profile: ProfileId) -> bm_sdk::MemoryRuntime {
    let platform = bm_sdk::MemoryStoreHandle::open_for_nonproduction_harness(
        bm_sdk::StoreBackendConfig::sqlite(&db.path, profile).expect("sqlite config"),
    )
    .expect("sqlite store");
    test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-bounded",
        &default_agent_subject_id("agent-main"),
    )
}

#[cfg(feature = "sqlite-store")]
fn seed_tight_budget_two_anchor_graph(db: &TempSqliteDb) -> (String, String, String, String) {
    let profile = host_embedded_profile();
    let runtime = open_sqlite_runtime(db, profile);
    let high_anchor = draft_with_keywords(
        "high anchor",
        "High anchor combining anchorpool and prioritysignal.",
        &["anchorpool", "prioritysignal"],
        "external_eval:high-anchor",
    );
    let high_neighbor = draft_with_keywords(
        "high neighbor",
        "High neighbor corroborating priority anchor.",
        &["highcorrob"],
        "external_eval:high-neighbor",
    );
    let mid_anchor = draft_with_keywords(
        "mid anchor",
        "Mid anchor matching only anchorpool.",
        &["anchorpool"],
        "external_eval:mid-anchor",
    );
    let low_anchor = draft_with_keywords(
        "low anchor",
        "Low anchor matching only anchorpool.",
        &["anchorpool"],
        "external_eval:low-anchor",
    );
    let high_anchor_id = high_anchor.stable_id().unwrap();
    let high_neighbor_id = high_neighbor.stable_id().unwrap();
    let mid_anchor_id = mid_anchor.stable_id().unwrap();
    let low_anchor_id = low_anchor.stable_id().unwrap();

    let mut drafts = vec![high_anchor, high_neighbor, mid_anchor, low_anchor];
    let mut mid_chain = vec![mid_anchor_id.clone()];
    for i in 0..35 {
        let neighbor = draft_with_keywords(
            &format!("mid-neighbor-{i}"),
            &format!("Dense mid neighbor {i}."),
            &["midcorrob"],
            &format!("external_eval:mid-neighbor-{i}"),
        );
        mid_chain.push(neighbor.stable_id().unwrap());
        drafts.push(neighbor);
    }
    let mut low_chain = vec![low_anchor_id.clone()];
    for i in 0..35 {
        let neighbor = draft_with_keywords(
            &format!("low-neighbor-{i}"),
            &format!("Dense low neighbor {i}."),
            &["lowcorrob"],
            &format!("external_eval:low-neighbor-{i}"),
        );
        low_chain.push(neighbor.stable_id().unwrap());
        drafts.push(neighbor);
    }
    seed_in_batches(&runtime, drafts);

    let mut graph = build_chain_graph_request(&[
        (&[high_anchor_id.clone(), high_neighbor_id.clone()], "high"),
        (&mid_chain, "mid"),
        (&low_chain, "low"),
    ]);
    // Each secondary anchor needs 35 distinct owner joins within its own
    // neighborhood. The two neighborhoods cannot both fit in 64 joins.
    for edge in &mut graph.edges {
        if edge.edge_id.starts_with("edge-mid-") {
            edge.from_node_id.clone_from(&mid_anchor_id);
        } else if edge.edge_id.starts_with("edge-low-") {
            edge.from_node_id.clone_from(&low_anchor_id);
        }
    }
    let gw = runtime
        .write_temporal_memory_graph(graph)
        .expect("write tight-budget multi-anchor graph");
    assert!(gw.accepted, "{:?}", gw.gate_failures);
    (
        high_anchor_id,
        high_neighbor_id,
        mid_anchor_id,
        low_anchor_id,
    )
}

#[cfg(feature = "sqlite-store")]
#[test]
fn graph_recall_closure_loads_only_selected_anchor_neighborhood_above_join_budget() {
    let profile = host_embedded_profile();
    let db = TempSqliteDb::new("graph-above-join");
    let runtime = open_sqlite_runtime(&db, profile);

    let alpha_1 = draft_with_keywords(
        "alpha anchor",
        "Alpha deployment checklist item one.",
        &["alphacheck"],
        "external_eval:alpha-1",
    );
    let alpha_2 = draft_with_keywords(
        "alpha neighbor",
        "Follow-up verification step two for deployment.",
        &["followupstep"],
        "external_eval:alpha-2",
    );
    let alpha_1_id = alpha_1.stable_id().unwrap();
    let alpha_2_id = alpha_2.stable_id().unwrap();

    let mut drafts = vec![alpha_1, alpha_2];
    let mut beta_ids = Vec::new();
    for i in 0..70 {
        let beta = draft_with_keywords(
            &format!("beta item {i}"),
            &format!("Unrelated beta cluster node {i}."),
            &["betacluster"],
            &format!("external_eval:beta-{i}"),
        );
        beta_ids.push(beta.stable_id().unwrap());
        drafts.push(beta);
    }
    seed_in_batches(&runtime, drafts);

    let gw = runtime
        .write_temporal_memory_graph(build_chain_graph_request(&[
            (&[alpha_1_id.clone(), alpha_2_id.clone()], "alpha"),
            (&beta_ids, "beta"),
        ]))
        .expect("write >max_validity_joins disconnected graph");
    assert!(gw.accepted, "{:?}", gw.gate_failures);

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "alphacheck".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("bounded anchor neighborhood recall above join budget");
    assert!(recall.graph_index_report.used);
    assert!(!recall.graph_index_report.maintenance_required);
    assert_eq!(recall.graph_index_report.filtered_node_count, 2);
    assert!(recall
        .graph_rerank
        .expanded_candidate_ids
        .contains(&ltm_candidate_id(&alpha_2_id)));
}

#[cfg(feature = "sqlite-store")]
#[test]
fn dense_graph_defers_excess_anchors_cleanly_while_prioritizing_top_query_anchor() {
    let db = TempSqliteDb::new("dense-graph-defer");
    let (_, high_neighbor_id, mid_anchor_id, low_anchor_id) =
        seed_tight_budget_two_anchor_graph(&db);
    let runtime = open_sqlite_runtime(&db, host_embedded_profile());

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "anchorpool prioritysignal".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("dense graph must defer excess anchor cleanly");
    assert!(recall.graph_index_report.used);
    assert!(!recall.graph_index_report.maintenance_required);
    assert_eq!(
        recall
            .graph_index_report
            .budget_deferred_source_anchor_count,
        1
    );
    assert!(
        !recall
            .graph_index_report
            .unmatched_source_anchor_ids
            .contains(&ltm_candidate_id(&mid_anchor_id))
            && !recall
                .graph_index_report
                .unmatched_source_anchor_ids
                .contains(&ltm_candidate_id(&low_anchor_id)),
        "budget-deferred anchors must not be misreported as unmatched: {:?}",
        recall.graph_index_report.unmatched_source_anchor_ids
    );
    assert!(recall
        .graph_rerank
        .expanded_candidate_ids
        .contains(&ltm_candidate_id(&high_neighbor_id)));
}

#[cfg(feature = "sqlite-store")]
#[test]
fn tampered_graph_index_still_fails_closed_when_join_budget_is_tight() {
    let db = TempSqliteDb::new("tampered-graph-tight");
    let (_, _, mid_anchor_id, low_anchor_id) = seed_tight_budget_two_anchor_graph(&db);

    let mid_index_key = memory_graph_recall_index_key(
        "space:owner-default",
        &default_agent_subject_id("agent-main"),
        &ltm_candidate_id(&mid_anchor_id),
    );
    let low_index_key = memory_graph_recall_index_key(
        "space:owner-default",
        &default_agent_subject_id("agent-main"),
        &ltm_candidate_id(&low_anchor_id),
    );
    // Both tied secondary anchors sort by storage_key; tamper the second one, which is guaranteed
    // to exceed `remaining` and therefore tests that tampered indexes are never deferred.
    let deferred_candidate_index_key = mid_index_key.max(low_index_key);
    let conn = rusqlite::Connection::open(&db.path).expect("open sqlite for tamper");
    let raw: String = conn
        .query_row(
            "SELECT value_json FROM bm_kv WHERE namespace = ?1 AND key = ?2",
            rusqlite::params![MEMORY_GRAPH_INDEX_NAMESPACE, deferred_candidate_index_key],
            |row| row.get(0),
        )
        .expect("read deferred-candidate graph index");
    let mut doc: serde_json::Value = serde_json::from_str(&raw).expect("parse graph index json");
    doc["dependency_digest"] = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    let updated = conn
        .execute(
            "UPDATE bm_kv_rows SET value_json = ?1 WHERE namespace = ?2 AND key = ?3 AND removed = 0",
            rusqlite::params![
                serde_json::to_string(&doc).expect("serialize tampered doc"),
                MEMORY_GRAPH_INDEX_NAMESPACE,
                deferred_candidate_index_key
            ],
        )
        .expect("update tampered graph index");
    assert_eq!(updated, 1);
    drop(conn);

    let runtime = open_sqlite_runtime(&db, host_embedded_profile());
    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "anchorpool prioritysignal".to_string(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("recall must fail closed rather than panic");
    assert!(!recall.graph_index_report.used);
    assert!(recall.graph_index_report.maintenance_required);
    assert!(!recall.graph_index_report.failures.is_empty());
}
