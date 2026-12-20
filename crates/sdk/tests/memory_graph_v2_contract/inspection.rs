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
    let row = snapshot
        .json_docs
        .iter_mut()
        .find(|doc| doc.namespace == "memory_graph_nodes")
        .unwrap();
    row.value["label"] = serde_json::json!("/tmp/corrupted-label");
    platform
        .replay_harness()
        .tamper_json_document_for_nonproduction_harness(&row.namespace, &row.key, row.value.clone())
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
    for row in snapshot.json_docs.iter().filter(|d| {
        matches!(
            d.namespace.as_str(),
            "memory_graph_manifests" | "memory_graph_revisions"
        )
    }) {
        platform
            .replay_harness()
            .delete_json_document_for_nonproduction_harness(&row.namespace, &row.key)
            .unwrap();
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
    let manifest = store
        .replay_harness()
        .export_store_snapshot()
        .unwrap()
        .json_docs
        .into_iter()
        .find(|d| d.namespace == "governed_evidence_source_claim_manifests")
        .unwrap();
    store
        .replay_harness()
        .delete_json_document_for_nonproduction_harness(&manifest.namespace, &manifest.key)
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
    let mut head = store
        .replay_harness()
        .export_store_snapshot()
        .unwrap()
        .json_docs
        .into_iter()
        .find(|d| d.namespace == "long_term_head_manifests")
        .unwrap();
    head.value["owner_ref"]["owner_plane"] = serde_json::json!("/private/forbidden/variant");
    store
        .replay_harness()
        .tamper_json_document_for_nonproduction_harness(&head.namespace, &head.key, head.value)
        .unwrap();
    let damaged = rt.list_memory_graph(request(1, None)).unwrap();
    assert!(matches!(
        damaged.graph_state,
        MemoryGraphReadState::MaintenanceRequired { .. }
    ));
    let wire = serde_json::to_string(&damaged).unwrap();
    assert!(!wire.contains(&head.key) && !wire.contains("/private/"));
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
