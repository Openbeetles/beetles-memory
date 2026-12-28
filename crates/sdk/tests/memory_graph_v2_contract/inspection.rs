use super::*;
use bm_sdk::{
    MemoryGraphInspectView, MemoryGraphListFilter, MemoryGraphListRequest, MemoryGraphReadState,
};
fn request(limit: usize, cursor: Option<String>) -> MemoryGraphListRequest {
    MemoryGraphListRequest {
        filter: MemoryGraphListFilter::default(),
        view: MemoryGraphInspectView::HostUi,
        limit,
        cursor,
    }
}

#[test]
fn governed_graph_cursor_pages_are_complete_opaque_and_version_bound() {
    let platform = support::empty_store_platform(support::host_test_profile());
    let runtime = test_runtime(platform.clone(), support::host_test_profile());
    let empty = runtime.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(empty.graph_state, MemoryGraphReadState::Empty);
    assert_eq!(empty.total_visible_nodes, Some(0));
    assert_eq!(
        runtime
            .list_memory_graph(request(0, None))
            .unwrap_err()
            .class(),
        Some(bm_core::ErrorClass::InvalidInput)
    );
    let entries = seed_drafts(
        &platform,
        &runtime,
        vec![
            draft("graph left", "Graph left owner.", "evidence:shared"),
            draft("graph right", "Graph right owner.", "evidence:shared"),
        ],
    );
    let (left, right) = owner_ids(&entries, "graph left", "graph right");
    let written = write_shared_graph(&runtime, &left, &right);
    assert!(written.accepted);
    let before = graph_docs(&platform);
    let all = runtime.list_memory_graph(request(32, None)).unwrap();
    assert_eq!(all.total_visible_nodes, Some(2), "{all:?}");
    assert_eq!(
        (all.nodes.len(), all.edges.len(), all.backlinks.len()),
        (2, 1, 1)
    );
    assert!(all.next_cursor.is_none());
    let first = runtime.list_memory_graph(request(1, None)).unwrap();
    let cursor = first.next_cursor.clone().unwrap();
    let second = runtime
        .list_memory_graph(request(1, Some(cursor.clone())))
        .unwrap();
    assert_eq!(first.as_of, second.as_of);
    assert_eq!(first.graph_state, second.graph_state);
    assert_eq!(first.nodes, all.nodes[..1]);
    assert_eq!(second.nodes, all.nodes[1..]);
    assert_eq!(first.backlinks, all.backlinks);
    assert_eq!(first.edges[0].edge_id, all.edges[0].edge_id);
    assert!(first.edges[0].cross_page_endpoint);
    assert!(second.next_cursor.is_none() && second.edges.is_empty() && second.backlinks.is_empty());
    let wire = serde_json::to_string(&first).unwrap();
    for raw in [
        left.as_str(),
        right.as_str(),
        "edge:left:right",
        "evidence:shared",
        "governed graph node",
        "fingerprint",
        runtime.subject_id(),
    ] {
        assert!(!wire.contains(raw), "leaked raw value {raw}");
    }
    assert!(wire.contains("opaque:recall-group:sha256:"));
    let mut changed = cursor.clone();
    changed.push('0');
    assert_eq!(
        runtime
            .list_memory_graph(request(1, Some(changed)))
            .unwrap_err()
            .class(),
        Some(bm_core::ErrorClass::InvalidInput)
    );
    let mut different = request(1, Some(cursor.clone()));
    different.filter.active_edges_only = true;
    assert!(runtime.list_memory_graph(different).is_err());
    assert_eq!(before, graph_docs(&platform));
    let mut next_graph = TemporalMemoryGraphWriteRequest {
        operation: "memory_graph.write".into(),
        nodes: vec![graph_node(&left, "evidence:shared")],
        node_owners: vec![long_term_node_owner(&left, &left)],
        edges: Vec::new(),
        backlinks: vec![EvidenceBacklink {
            source_kind: "long_term_memory".into(),
            source_id: "evidence:shared".into(),
            fingerprint: "fp:evidence:shared".into(),
        }],
    };
    next_graph.nodes[0].label = "/tmp/secret/label".into();
    let update = runtime.write_temporal_memory_graph(next_graph).unwrap();
    assert!(update.accepted, "{update:?}");
    assert_eq!(
        runtime
            .list_memory_graph(request(1, Some(cursor)))
            .unwrap_err()
            .class(),
        Some(bm_core::ErrorClass::Conflict)
    );
    let after = runtime.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(after.total_visible_nodes, Some(1));
    assert!(!serde_json::to_string(&after)
        .unwrap()
        .contains("/tmp/secret"));

    let mut snapshot = platform.replay_harness().export_store_snapshot().unwrap();
    let (row_key, row_value) = snapshot
        .json
        .get_mut("memory_graph_nodes")
        .and_then(|docs| docs.iter_mut().next())
        .unwrap();
    row_value["label"] = serde_json::json!("/tmp/corrupted-label");
    platform
        .replay_harness()
        .tamper_json_document_for_nonproduction_harness(
            "memory_graph_nodes",
            row_key,
            row_value.clone(),
        )
        .unwrap();
    let failure = runtime.list_memory_graph(request(1, None)).unwrap();
    assert!(matches!(
        failure.graph_state,
        MemoryGraphReadState::MaintenanceRequired { .. }
    ));
    assert_eq!(failure.total_visible_nodes, None);
    assert!(
        failure.nodes.is_empty()
            && failure.edges.is_empty()
            && failure.backlinks.is_empty()
            && failure.next_cursor.is_none()
    );
    assert!(!serde_json::to_string(&failure).unwrap().contains("/tmp/"));
    for ns in ["memory_graph_manifests", "memory_graph_revisions"] {
        if let Some(docs) = snapshot.json.get(ns) {
            for key in docs.keys() {
                platform
                    .replay_harness()
                    .delete_json_document_for_nonproduction_harness(ns, key)
                    .unwrap();
            }
        }
    }
    let orphan = runtime.list_memory_graph(request(1, None)).unwrap();
    assert!(matches!(
        orphan.graph_state,
        MemoryGraphReadState::MaintenanceRequired { .. }
    ));
    assert_eq!(orphan.total_visible_nodes, None);
}

#[test]
fn another_human_on_same_mount_cannot_follow_a_private_graph_edge_or_cursor() {
    let store = support::empty_store_platform(support::host_test_profile());
    let mut registry = SubjectRegistry::single_agent_default("owner-default", "agent-a").unwrap();
    let extra = bm_sdk::primary_human_subject_id("viewer-b");
    registry
        .upsert_subject(SubjectDescriptor::new(
            &extra,
            bm_sdk::SubjectKind::HumanUser,
            "B",
            bm_sdk::SubjectVisibility::Visible,
        ))
        .unwrap();
    let mount = |who: &str| {
        support::test_runtime_with_subject_registry(
            store.clone(),
            "agent-a",
            who,
            "chat-1",
            registry.clone(),
        )
    };
    let a = mount(&bm_sdk::primary_human_subject_id("owner-default"));
    let b = mount(&extra);
    let mut restricted = draft("graph private", "A private fact", "evidence:shared");
    restricted.subject_visibility =
        MemorySubjectVisibilityPolicy::private_for(a.subject_registry(), a.scoped_runtime())
            .unwrap();
    let entries = seed_drafts(
        &store,
        &a,
        vec![
            draft("graph public", "Public fact", "evidence:shared"),
            restricted,
        ],
    );
    let (public, private) = owner_ids(&entries, "graph public", "graph private");
    let write = write_shared_graph(&a, &public, &private);
    assert!(write.accepted, "{write:?}");
    let own = a.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(own.total_visible_nodes, Some(2));
    let other = b.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(other.total_visible_nodes, Some(1), "{other:?}");
    assert!(matches!(
        other.graph_state,
        MemoryGraphReadState::Ready { .. }
    ));
    assert!(other.edges.is_empty() && other.next_cursor.is_none());
    assert!(other.backlinks.is_empty() && other.nodes[0].evidence_refs.is_empty());
    assert!(b
        .list_memory_graph(request(1, Some(own.next_cursor.unwrap())))
        .is_err());
    let mut filtered = request(1, None);
    filtered.filter.owner_planes = vec![GovernedMemoryOwnerPlane::EvidenceDocument];
    let none = b.list_memory_graph(filtered).unwrap();
    assert_eq!(none.graph_state, MemoryGraphReadState::Empty);
    assert_eq!(none.total_visible_nodes, Some(0));
}

#[test]
fn graph_load_budget_error_is_neither_maintenance_nor_empty() {
    let profile = support::host_test_profile();
    let mut budget = support::empty_store_platform(profile)
        .runtime_budget()
        .graph_expansion_budget;
    budget.max_graph_nodes_loaded = 1;
    let limits = bm_sdk::NonproductionRuntimeBudgetLimits::new()
        .try_with_graph_expansion_budget(budget)
        .unwrap();
    let store = support::empty_store_platform_with_budget(profile, limits);
    let rt = test_runtime(store.clone(), profile);
    let entries = seed_drafts(
        &store,
        &rt,
        vec![
            draft("left", "Left fact", "evidence:shared"),
            draft("right", "Right fact", "evidence:shared"),
        ],
    );
    let (left, right) = owner_ids(&entries, "left", "right");
    assert!(write_shared_graph(&rt, &left, &right).accepted);
    let error = rt.list_memory_graph(request(1, None)).unwrap_err();
    assert_eq!(error.stage(), "memory_graph.list");
    assert!(error.to_string().contains("graph_read_budget_exceeded"));
}

#[test]
fn graph_retirement_and_chat_boundaries_are_independent_of_shared_owner_lifetime() {
    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let old = test_runtime(store.clone(), profile);
    let mut local = draft("local", "Only chat one", "evidence:shared");
    local.source_scope = Some(bm_sdk::LongTermMemorySourceScope::Chat);
    let entries = seed_drafts(
        &store,
        &old,
        vec![local, draft("global", "Common fact", "evidence:shared")],
    );
    let (left, right) = owner_ids(&entries, "local", "global");
    assert!(write_shared_graph(&old, &left, &right).accepted);
    let first = old.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(first.total_visible_nodes, Some(2));
    let other = support::test_runtime_with_chat(store.clone(), profile, "chat-2");
    let across = other.list_memory_graph(request(2, None)).unwrap();
    assert_eq!(across.total_visible_nodes, Some(1));
    assert!(across.edges.is_empty());
    assert!(other
        .list_memory_graph(request(1, first.next_cursor.clone()))
        .is_err());

    let root = store
        .subject_authority_root(old.memory_space_id())
        .unwrap()
        .unwrap();
    let prior = root.registry.active_ref(old.subject_id()).unwrap();
    let original = root.registry.subject(old.subject_id()).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = bm_sdk::SubjectLifecycleState::Retired;
    let mut rows = root.registry.clone();
    rows.upsert_subject(retired).unwrap();
    let retired = store
        .compare_exchange_subject_registry(&root, rows)
        .unwrap();
    let mut rows = retired.registry.clone();
    rows.recreate_subject(&prior, original).unwrap();
    store
        .compare_exchange_subject_registry(&retired, rows)
        .unwrap();
    assert!(old.list_memory_graph(request(1, None)).is_err());
    let new = test_runtime(store.clone(), profile);
    let empty = new.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(empty.graph_state, MemoryGraphReadState::Empty);
    assert!(new
        .list_memory_graph(request(1, first.next_cursor))
        .is_err());
    assert!(write_shared_graph(&new, &left, &right).accepted);
    assert_eq!(
        new.list_memory_graph(request(2, None))
            .unwrap()
            .total_visible_nodes,
        Some(2)
    );
    assert_eq!(
        graph_docs(&store)
            .iter()
            .filter(|(ns, _, _)| ns == "memory_graph_manifests")
            .count(),
        2
    );
}

#[test]
fn graph_time_is_pinned_across_pages_and_self_edges_are_owned_once() {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };
    struct Clock(AtomicU64);
    impl bm_sdk::MemoryClock for Clock {
        fn now_secs(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }
    let clock = Arc::new(Clock(AtomicU64::new(1_800_000_000)));
    let store = support::empty_store_platform(support::host_test_profile());
    let rt = bm_sdk::MemoryRuntime::builder()
        .identity(bm_sdk::MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .scope(bm_sdk::MemoryScope::new("local", "chat-1").unwrap())
        .store(store.clone())
        .clock(clock.clone())
        .build()
        .unwrap();
    let entries = seed_drafts(
        &store,
        &rt,
        vec![draft("graph owner", "Graph fact", "evidence:graph")],
    );
    let owner = &entries[0].id;
    let node_names = ["/private/path/a", "/private/path/b"];
    let mut edges = Vec::new();
    for name in node_names {
        let mut edge = graph_edge(&format!("{name}/edge"), name, name, "edge-only");
        edge.validity.valid_until = Some(1_800_000_001);
        edges.push(edge);
    }
    let write = rt
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".into(),
            edges,
            nodes: node_names
                .iter()
                .map(|id| graph_node(id, "evidence:graph"))
                .collect(),
            node_owners: node_names
                .iter()
                .map(|id| long_term_node_owner(id, owner))
                .collect(),
            backlinks: ["evidence:graph", "edge-only"]
                .iter()
                .map(|id| EvidenceBacklink {
                    source_kind: "/private/path/source".into(),
                    source_id: id.to_string(),
                    fingerprint: "/private/path/fingerprint".into(),
                })
                .collect(),
        })
        .unwrap();
    assert!(write.accepted, "{write:?}");
    let mut query = request(1, None);
    query.filter.active_edges_only = true;
    let a = rt.list_memory_graph(query.clone()).unwrap();
    assert_eq!((a.nodes.len(), a.edges.len(), a.backlinks.len()), (1, 1, 2));
    assert!(!a.edges[0].cross_page_endpoint);
    assert!(!serde_json::to_string(&a)
        .unwrap()
        .contains("/private/path/"));
    clock.0.fetch_add(2, Ordering::SeqCst);
    let after = rt.list_memory_graph(query.clone()).unwrap();
    assert!(after.edges.is_empty());
    query.cursor = Some(a.next_cursor.unwrap());
    let b = rt.list_memory_graph(query.clone()).unwrap();
    assert_eq!(a.as_of, b.as_of);
    assert_eq!((b.nodes.len(), b.edges.len(), b.backlinks.len()), (1, 1, 0));
    assert_ne!(a.edges[0].edge_id, b.edges[0].edge_id);
    assert_eq!(b.edges[0].to_node_id, b.nodes[0].node_id);
    assert!(b.next_cursor.is_none());
    clock.0.fetch_add(3600, Ordering::SeqCst);
    assert_eq!(
        rt.list_memory_graph(query).unwrap_err().class(),
        Some(bm_core::ErrorClass::InvalidInput)
    );
}

fn graph_with_timed_evidence() -> (MemoryStoreHandle, bm_sdk::MemoryRuntime) {
    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let runtime = test_runtime(store.clone(), profile);
    let now = runtime.config().clock.now_secs();
    let body = "graph-evidence-private-value";
    let locator = "opaque://graph-private-path";
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section".into(),
        ordinal: 0,
        body: body.into(),
    }];
    let group = canonical_recall_evidence_group(locator);
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: runtime.memory_space_id().into(),
        mounted_subject_id: runtime.subject_id().into(),
        document_id: "graph:timed".into(),
        scope: Default::default(),
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: Some(now + 10),
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.into(),
        canonical_evidence_group: group.clone(),
        evidence_family_group: None,
        source_revision: 1,
        body: body.into(),
        content_digest: governed_evidence_document_content_digest(
            locator, &group, None, body, &chunks,
        ),
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: now,
    };
    runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(draft),
            }],
        })
        .unwrap();
    let before = runtime.list_memory_graph(request(1, None)).unwrap();
    assert_eq!((before.nodes.len(), before.backlinks.len()), (1, 1));
    (store, runtime)
}

#[test]
fn graph_rejects_lost_evidence_claim_manifest_in_its_snapshot() {
    let (store, runtime) = graph_with_timed_evidence();
    let (manifest_key, _) = store
        .replay_harness()
        .export_store_snapshot()
        .unwrap()
        .json
        .remove("governed_evidence_source_claim_manifests")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    store
        .replay_harness()
        .delete_json_document_for_nonproduction_harness(
            "governed_evidence_source_claim_manifests",
            &manifest_key,
        )
        .unwrap();
    let report = runtime.list_memory_graph(request(1, None)).unwrap();
    assert!(
        matches!(
            report.graph_state,
            MemoryGraphReadState::MaintenanceRequired { .. }
        ),
        "{report:?}"
    );
    assert!(
        report.total_visible_nodes.is_none()
            && report.nodes.is_empty()
            && report.backlinks.is_empty()
    );
}

#[test]
fn graph_expired_evidence_is_invisible_even_when_the_document_still_exists() {
    let (store, runtime) = graph_with_timed_evidence();
    let after = bm_sdk::MemoryRuntime::builder()
        .identity(runtime.identity().clone())
        .scope(runtime.scope().clone())
        .subject_id(runtime.subject_id())
        .clock(support::fixed_clock(runtime.config().clock.now_secs() + 10))
        .store(store)
        .build()
        .unwrap();
    let report = after.list_memory_graph(request(1, None)).unwrap();
    assert_eq!(report.graph_state, MemoryGraphReadState::Empty);
    assert_eq!(report.total_visible_nodes, Some(0));
    assert!(report.nodes.is_empty() && report.backlinks.is_empty());
}

#[test]
fn graph_empty_response_still_respects_serialized_bytes() {
    let profile = support::host_test_profile();
    let mut store_budget = support::empty_store_platform(profile)
        .runtime_budget()
        .store_budget;
    store_budget.export_max_bytes = 1;
    let limits = bm_sdk::NonproductionRuntimeBudgetLimits::new()
        .try_with_store_budget_limit(store_budget)
        .unwrap();
    let store = support::empty_store_platform_with_budget(profile, limits);
    let rt = test_runtime(store, profile);
    let err = rt.list_memory_graph(request(1, None)).unwrap_err();
    assert!(err.to_string().contains("graph_read_budget_exceeded"));
}

#[test]
fn graph_malformed_head_never_exposes_the_physical_key_or_raw_enum_value() {
    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let rt = test_runtime(store.clone(), profile);
    let entries = seed_drafts(
        &store,
        &rt,
        vec![
            draft("graph left", "Left fact", "evidence:shared"),
            draft("graph right", "Right fact", "evidence:shared"),
        ],
    );
    let (left, right) = owner_ids(&entries, "graph left", "graph right");
    assert!(write_shared_graph(&rt, &left, &right).accepted);
    let (head_key, mut head_value) = store
        .replay_harness()
        .export_store_snapshot()
        .unwrap()
        .json
        .remove("long_term_head_manifests")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    head_value["owner_ref"]["owner_plane"] = serde_json::json!("/private/forbidden/variant");
    store
        .replay_harness()
        .tamper_json_document_for_nonproduction_harness(
            "long_term_head_manifests",
            &head_key,
            head_value,
        )
        .unwrap();
    let damaged = rt.list_memory_graph(request(1, None)).unwrap();
    assert!(matches!(
        damaged.graph_state,
        MemoryGraphReadState::MaintenanceRequired { .. }
    ));
    let wire = serde_json::to_string(&damaged).unwrap();
    assert!(!wire.contains(&head_key) && !wire.contains("/private/"));
}

#[test]
fn graph_dense_owner_never_returns_a_partial_neighborhood() {
    let profile = support::host_test_profile();
    let mut store_budget = support::empty_store_platform(profile)
        .runtime_budget()
        .store_budget;
    store_budget.export_max_bytes = 1024;
    let limits = bm_sdk::NonproductionRuntimeBudgetLimits::new()
        .try_with_store_budget_limit(store_budget)
        .unwrap();
    let store = support::empty_store_platform_with_budget(profile, limits);
    let rt = test_runtime(store.clone(), profile);
    let entries = seed_drafts(
        &store,
        &rt,
        vec![draft("graph owner", "Dense fact", "evidence:shared")],
    );
    let owner = &entries[0].id;
    let edges = (0..8)
        .map(|i| graph_edge(&format!("e:{i}"), owner, owner, "evidence:shared"))
        .collect();
    let result = rt
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".into(),
            nodes: vec![graph_node(owner, "evidence:shared")],
            node_owners: vec![long_term_node_owner(owner, owner)],
            edges,
            backlinks: vec![EvidenceBacklink {
                source_kind: "fact".into(),
                source_id: "evidence:shared".into(),
                fingerprint: "fp:shared".into(),
            }],
        })
        .unwrap();
    assert!(result.accepted, "{result:?}");
    let error = rt.list_memory_graph(request(1, None)).unwrap_err();
    assert!(
        error.to_string().contains("graph_read_budget_exceeded"),
        "{error}"
    );
}

#[test]
fn graph_whitelisted_display_fields_and_entity_filter_paginate_without_leaks() {
    use bm_core::memory::{
        canonical_evidence_ref_from_source, CanonicalEntityKey, CanonicalEntityKind,
        CanonicalEntityRef,
    };

    let profile = support::host_test_profile();
    let store = support::empty_store_platform(profile);
    let mut registry = SubjectRegistry::single_agent_default("owner-default", "agent-a").unwrap();
    let viewer_b = bm_sdk::primary_human_subject_id("viewer-b");
    registry
        .upsert_subject(SubjectDescriptor::new(
            &viewer_b,
            bm_sdk::SubjectKind::HumanUser,
            "B",
            bm_sdk::SubjectVisibility::Visible,
        ))
        .unwrap();
    let mount = |who: &str| {
        support::test_runtime_with_subject_registry(
            store.clone(),
            "agent-a",
            who,
            "chat-1",
            registry.clone(),
        )
    };
    let a = mount(&bm_sdk::primary_human_subject_id("owner-default"));
    let b = mount(&viewer_b);

    let mut left_draft = draft(
        "morning coffee ritual",
        "Left visible fact",
        "evidence:shared",
    );
    left_draft.canonical_entities = vec![
        CanonicalEntityRef {
            key: CanonicalEntityKey {
                kind: CanonicalEntityKind::Product,
                canonical_id: "entity:espresso-machine".into(),
            },
            display_label: Some("Espresso Machine".into()),
            aliases: vec![],
            evidence_refs: vec![canonical_evidence_ref_from_source("evidence:shared").unwrap()],
        },
        CanonicalEntityRef {
            key: CanonicalEntityKey {
                kind: CanonicalEntityKind::Concept,
                canonical_id: "entity:secret-raw-canonical-id".into(),
            },
            display_label: None,
            aliases: vec![],
            evidence_refs: vec![canonical_evidence_ref_from_source("evidence:shared").unwrap()],
        },
    ];

    let mut right_draft = draft(
        "evening coffee walk",
        "Right visible fact",
        "evidence:shared",
    );
    right_draft
        .supporting_citations
        .push("evidence:hidden-private".into());
    right_draft.canonical_entities = vec![
        CanonicalEntityRef {
            key: CanonicalEntityKey {
                kind: CanonicalEntityKind::Place,
                canonical_id: "entity:espresso-bar".into(),
            },
            display_label: Some("Espresso Bar".into()),
            aliases: vec![],
            evidence_refs: vec![canonical_evidence_ref_from_source("evidence:shared").unwrap()],
        },
        CanonicalEntityRef {
            key: CanonicalEntityKey {
                kind: CanonicalEntityKind::Concept,
                canonical_id: "entity:hidden-only".into(),
            },
            display_label: Some("Hidden Only Entity".into()),
            aliases: vec![],
            evidence_refs: vec![
                canonical_evidence_ref_from_source("evidence:hidden-private").unwrap(),
            ],
        },
    ];

    let mut restricted_draft = draft(
        "private diary",
        "Hidden private fact",
        "evidence:hidden-private",
    );
    restricted_draft.subject_visibility =
        MemorySubjectVisibilityPolicy::private_for(a.subject_registry(), a.scoped_runtime())
            .unwrap();

    let entries = seed_drafts(&store, &a, vec![left_draft, right_draft, restricted_draft]);
    let (left_id, right_id) = owner_ids(&entries, "morning coffee ritual", "evening coffee walk");
    let hidden_id = entries
        .iter()
        .find(|e| e.topic == "private_diary")
        .unwrap()
        .id
        .clone();

    let mut left_node = graph_node(&left_id, "evidence:shared");
    left_node.label = "/tmp/secret/label private_raw:leak".into();
    let mut right_node = graph_node(&right_id, "evidence:shared");
    right_node.label = "backend_trace:internal-node".into();
    let hidden_node = graph_node(&hidden_id, "evidence:hidden-private");

    let write = a
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".into(),
            nodes: vec![left_node, right_node, hidden_node],
            node_owners: vec![
                long_term_node_owner(&left_id, &left_id),
                long_term_node_owner(&right_id, &right_id),
                long_term_node_owner(&hidden_id, &hidden_id),
            ],
            edges: vec![graph_edge(
                "edge:l:r",
                &left_id,
                &right_id,
                "evidence:shared",
            )],
            backlinks: vec![
                EvidenceBacklink {
                    source_kind: "fact".into(),
                    source_id: "evidence:shared".into(),
                    fingerprint: "fp:shared".into(),
                },
                EvidenceBacklink {
                    source_kind: "fact".into(),
                    source_id: "evidence:hidden-private".into(),
                    fingerprint: "fp:hidden".into(),
                },
            ],
        })
        .unwrap();
    assert!(write.accepted, "{write:?}");

    // Upsert an EvidenceDocument whose logical_document_id carries a :path: relative path.
    let now = a.config().clock.now_secs();
    let body = "synced note content";
    let locator = "file:///Users/alice/vault/secret/diary.md";
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "sec-0".into(),
        ordinal: 0,
        body: body.into(),
    }];
    let group = canonical_recall_evidence_group(locator);
    let ev_draft = GovernedEvidenceDocumentDraft {
        memory_space_id: a.memory_space_id().into(),
        mounted_subject_id: a.subject_id().into(),
        document_id: "doc:local-note".into(),
        scope: Default::default(),
        collection_id: Some("notes".into()),
        logical_document_id: Some("local_knowledge:notes:path:secret/diary.md".into()),
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::File,
        source_locator: locator.into(),
        canonical_evidence_group: group.clone(),
        evidence_family_group: None,
        source_revision: 1,
        body: body.into(),
        content_digest: governed_evidence_document_content_digest(
            locator, &group, None, body, &chunks,
        ),
        chunks,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: now,
    };
    a.write(MemoryWriteRequest::GovernedEvidenceDocuments {
        mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
            draft: Box::new(ev_draft),
        }],
    })
    .unwrap();

    // Positive control: viewer A (who owns the private node) sees "Hidden Only Entity".
    let own = a.list_memory_graph(request(16, None)).unwrap();
    assert!(
        own.nodes.iter().any(|n| n
            .canonical_entities
            .iter()
            .any(|e| e == "Hidden Only Entity")),
        "positive control failed: viewer A should see Hidden Only Entity in {own:?}"
    );

    // Primary assertions on viewer B: zero sentinels and strict whitelisted display fields.
    let all = b.list_memory_graph(request(16, None)).unwrap();
    assert_eq!(all.total_visible_nodes, Some(3), "{all:?}");
    let wire = serde_json::to_string(&all).unwrap();
    for forbidden in [
        "/tmp/secret/label",
        "private_raw:",
        "backend_trace:",
        "secret-raw-canonical-id",
        "Hidden Only Entity",
        "secret/diary.md",
        ":path:",
        left_id.as_str(),
        right_id.as_str(),
        hidden_id.as_str(),
    ] {
        assert!(
            !wire.contains(forbidden),
            "leaked sentinel `{forbidden}` in {wire}"
        );
    }
    let labels: Vec<Option<&str>> = all
        .nodes
        .iter()
        .map(|n| n.display_label.as_deref())
        .collect();
    assert!(
        labels.contains(&Some("morning_coffee_ritual")),
        "{labels:?}"
    );
    assert!(labels.contains(&Some("evening_coffee_walk")), "{labels:?}");
    assert!(labels.contains(&Some("notes")), "{labels:?}");
    for node in &all.nodes {
        assert_eq!(
            node.supporting_citation_count as usize,
            node.evidence_refs.len()
        );
        assert!(node.updated_at.is_some());
    }

    // Blank entity_filter normalizes to None.
    let mut blank_req = request(16, None);
    blank_req.filter.entity_filter = Some("   ".into());
    assert_eq!(
        b.list_memory_graph(blank_req).unwrap().total_visible_nodes,
        Some(3)
    );

    // Overlong entity_filter (> 128 chars) fails with InvalidInput.
    let mut too_long = request(8, None);
    too_long.filter.entity_filter = Some("a".repeat(129));
    assert_eq!(
        b.list_memory_graph(too_long).unwrap_err().class(),
        Some(bm_core::ErrorClass::InvalidInput)
    );

    // Case/whitespace-normalized entity_filter paginates across pages without cursor stall.
    let mut filtered = request(1, None);
    filtered.filter.entity_filter = Some("  ESPRESSO  ".into());
    let p1 = b.list_memory_graph(filtered.clone()).unwrap();
    assert_eq!(p1.total_visible_nodes, Some(2));
    assert_eq!(p1.nodes.len(), 1);
    let cursor = p1.next_cursor.clone().unwrap();
    let mut page2_req = filtered.clone();
    page2_req.cursor = Some(cursor.clone());
    let p2 = b.list_memory_graph(page2_req).unwrap();
    assert_eq!(p2.nodes.len(), 1);
    assert!(p2.next_cursor.is_none());
    assert_ne!(p1.nodes[0].node_id, p2.nodes[0].node_id);

    // Changing entity_filter invalidates the cursor.
    let mut mismatched = request(1, Some(cursor));
    mismatched.filter.entity_filter = Some("notes".into());
    assert_eq!(
        b.list_memory_graph(mismatched).unwrap_err().class(),
        Some(bm_core::ErrorClass::InvalidInput)
    );

    // Filtering by hidden entity / raw canonical_id / private diary returns Empty disclosure.
    for probe in ["hidden only", "secret-raw-canonical-id", "private diary"] {
        let mut req = request(8, None);
        req.filter.entity_filter = Some(probe.into());
        let resp = b.list_memory_graph(req).unwrap();
        assert_eq!(resp.graph_state, MemoryGraphReadState::Empty, "{probe}");
        assert_eq!(resp.total_visible_nodes, Some(0), "{probe}");
    }
}

#[cfg(feature = "sqlite-store")]
#[test]
fn graph_whitelisted_display_fields_and_entity_filter_survive_sqlite_reopen() {
    use bm_core::memory::{
        canonical_evidence_ref_from_source, CanonicalEntityKey, CanonicalEntityKind,
        CanonicalEntityRef,
    };

    let profile = support::host_test_profile();
    let dir = std::env::temp_dir().join(format!(
        "bm-graph-display-reopen-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("graph_display.sqlite");
    let config = bm_sdk::StoreBackendConfig::sqlite(&db_path, profile).unwrap();

    let first_store = support::open_memory_store(config.clone()).unwrap();
    let rt1 = test_runtime(first_store.clone(), profile);
    let mut item = draft("solar battery plan", "Solar note", "evidence:solar");
    item.canonical_entities = vec![CanonicalEntityRef {
        key: CanonicalEntityKey {
            kind: CanonicalEntityKind::Project,
            canonical_id: "entity:solar-grid".into(),
        },
        display_label: Some("Solar Grid".into()),
        aliases: vec![],
        evidence_refs: vec![canonical_evidence_ref_from_source("evidence:solar").unwrap()],
    }];
    let entries = seed_drafts(&first_store, &rt1, vec![item]);
    let owner = &entries[0].id;
    let write = rt1
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".into(),
            nodes: vec![graph_node(owner, "evidence:solar")],
            node_owners: vec![long_term_node_owner(owner, owner)],
            edges: Vec::new(),
            backlinks: vec![EvidenceBacklink {
                source_kind: "fact".into(),
                source_id: "evidence:solar".into(),
                fingerprint: "fp:solar".into(),
            }],
        })
        .unwrap();
    assert!(write.accepted, "{write:?}");
    drop(rt1);
    drop(first_store);

    let reopened_store = support::open_memory_store(config).unwrap();
    let rt2 = test_runtime(reopened_store, profile);
    let mut req = request(8, None);
    req.filter.entity_filter = Some("solar grid".into());
    let report = rt2.list_memory_graph(req).unwrap();
    assert_eq!(report.total_visible_nodes, Some(1));
    assert_eq!(
        report.nodes[0].display_label.as_deref(),
        Some("solar_battery_plan")
    );
    assert_eq!(report.nodes[0].canonical_entities, vec!["Solar Grid"]);
    assert_eq!(report.nodes[0].supporting_citation_count, 1);
    assert!(report.nodes[0].updated_at.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
