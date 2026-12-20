#![cfg(feature = "local-knowledge-sync")]

mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, EvidenceDocumentScope,
    LocalKnowledgeSyncConfig, MemoryCapabilityPolicy, MemoryEvidenceDocumentListRequest,
    MemoryIdentity, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    NoopMemoryAuditSink, SubjectRegistry, SubjectScopedRuntime,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("bm-k4-{label}-{}-{unique}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
        .expect("build k4 test runtime")
}

#[test]
fn local_knowledge_sync_rejects_symlinks_truncates_oversized_files_and_splits_markdown_text_json_csv(
) {
    let root = TempDirGuard::new("scan");
    let kb_dir = root.0.join("kb");
    let outside_dir = root.0.join("outside");
    let outside_subdir = root.0.join("outside_dir");
    fs::create_dir_all(kb_dir.join("nested")).expect("create kb/nested");
    fs::create_dir_all(&outside_dir).expect("create outside dir");
    fs::create_dir_all(&outside_subdir).expect("create outside_subdir");

    fs::write(
        kb_dir.join("handbook.md"),
        "# Shipping Policy\nStandard parcel_alpha_rule ships within 48 hours.\n\n## Returns\nDamaged goods qualify for full_refund_beta_clause within 7 days.\n\n### Exceptions\nGift cards are nonrefundable_gamma_note.",
    )
    .expect("write markdown");
    fs::write(
        kb_dir.join("nested/notes.txt"),
        "Plain note delta_plain_marker explaining manual calibration.",
    )
    .expect("write txt");
    fs::write(
        kb_dir.join("catalog.json"),
        r#"{"sku":"SKU-909","rule":"json_catalog_epsilon_entry"}"#,
    )
    .expect("write json");
    fs::write(
        kb_dir.join("tiers.csv"),
        "tier,threshold\nvip_csv_zeta_row,1000\n",
    )
    .expect("write csv");
    fs::write(
        kb_dir.join("ignored.bin"),
        "binary_should_not_be_indexed_sentinel",
    )
    .expect("write ignored extension");
    fs::write(
        kb_dir.join("oversized.txt"),
        format!("prefix_keep_omega {}", "A".repeat(4_096)),
    )
    .expect("write oversized txt");

    let secret_outside_file = outside_dir.join("secret.md");
    fs::write(
        &secret_outside_file,
        "symlink_target_must_never_be_ingested",
    )
    .expect("secret file");
    fs::write(
        outside_subdir.join("sub_secret.txt"),
        "symlink_dir_target_must_never_be_ingested",
    )
    .expect("secret dir file");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret_outside_file, kb_dir.join("escape_link.md"))
            .expect("create symlink file");
        std::os::unix::fs::symlink(&outside_subdir, kb_dir.join("escape_dir_link"))
            .expect("create symlink dir");
    }

    let profile = support::host_test_profile();
    let db_path = root.0.join("sync_k4.db");
    let platform = support::open_memory_store(
        bm_sdk::StoreBackendConfig::sqlite(&db_path, profile).expect("sqlite config"),
    )
    .expect("open sqlite store");
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-k4").expect("registry");
    let runtime = build_scoped_runtime(
        platform,
        "agent-k4",
        "chat-k4",
        registry,
        true,
        1_800_000_000,
    );

    let mut cfg = LocalKnowledgeSyncConfig::new(&kb_dir, "local_notes");
    cfg.max_file_bytes = 256;
    cfg.target_part_bytes = 1024;
    let report = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("sync local directory");

    assert_eq!(report.scanned_files, 5);
    assert_eq!(report.created_documents, 5);
    assert_eq!(report.updated_documents, 0);
    assert_eq!(report.unchanged_documents, 0);
    #[cfg(unix)]
    assert_eq!(report.skipped_symlinks.len(), 2);
    assert_eq!(report.truncated_files, vec!["oversized.txt".to_string()]);

    let listed = runtime
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: Some("local_notes".to_string()),
            logical_document_id: None,
            include_expired: false,
            cursor: None,
            limit: 64,
        })
        .expect("list synced docs");
    assert_eq!(listed.total_matched, 5);

    for needle in [
        "parcel_alpha_rule",
        "full_refund_beta_clause",
        "delta_plain_marker",
        "json_catalog_epsilon_entry",
        "vip_csv_zeta_row",
        "prefix_keep_omega",
    ] {
        let recall = runtime
            .recall(MemoryRecallRequest {
                query: needle.to_string(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
                temporal_operation: MemoryRecallTemporalOperation::Current,
            })
            .expect("recall synced file content");
        assert!(
            !recall.delivery_report.rendered_capsules.is_empty(),
            "expected synced term {needle} to be recalled"
        );
    }

    for forbidden in [
        "binary_should_not_be_indexed_sentinel",
        "symlink_target_must_never_be_ingested",
        "symlink_dir_target_must_never_be_ingested",
    ] {
        let recall = runtime
            .recall(MemoryRecallRequest {
                query: forbidden.to_string(),
                limit: 4,
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
                temporal_operation: MemoryRecallTemporalOperation::Current,
            })
            .expect("recall forbidden check");
        assert!(
            recall.delivery_report.rendered_capsules.is_empty(),
            "forbidden term {forbidden} leaked into store"
        );
    }
}

#[test]
fn local_knowledge_sync_is_idempotent_noop_and_prunes_deleted_files() {
    let root = TempDirGuard::new("idempotent-prune");
    let kb_dir = root.0.join("docs");
    fs::create_dir_all(&kb_dir).expect("create docs dir");

    let guide_path = kb_dir.join("guide.md");
    let multi_part_markdown = format!(
        "# Part One\n{}\n\n# Part Two\n{}",
        "Guide_part_one_anchor ".repeat(90),
        "Guide_part_two_anchor ".repeat(90),
    );
    fs::write(&guide_path, &multi_part_markdown).expect("write multi-part guide");
    let faq_path = kb_dir.join("faq.txt");
    fs::write(
        &faq_path,
        "Temporary_faq_delete_target remains searchable before deletion.",
    )
    .expect("write faq");

    let profile = support::host_test_profile();
    let platform = support::open_memory_store(
        bm_sdk::StoreBackendConfig::sqlite(root.0.join("sync_prune.db"), profile)
            .expect("sqlite config"),
    )
    .expect("open sqlite store");
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-k4").expect("registry");
    let runtime = build_scoped_runtime(
        platform,
        "agent-k4",
        "chat-prune",
        registry,
        true,
        1_800_000_000,
    );

    let mut cfg = LocalKnowledgeSyncConfig::new(&kb_dir, "shared_docs");
    cfg.scope = EvidenceDocumentScope::SpaceShared;
    cfg.privacy = MemoryPrivacyClass::PublicRuntime;
    cfg.target_part_bytes = 1200;

    let first = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("initial sync");
    assert_eq!(first.scanned_files, 2);
    assert_eq!(first.created_documents, 2);
    assert_eq!(first.updated_documents, 0);
    assert!(first.transactions_committed >= 2);

    let listed_first = runtime
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: Some(EvidenceDocumentScope::SpaceShared),
            collection_id: Some("shared_docs".to_string()),
            logical_document_id: None,
            include_expired: false,
            cursor: None,
            limit: 64,
        })
        .expect("list multi-part guide");
    let guide_id = listed_first
        .documents
        .iter()
        .find(|d| d.part_count.unwrap() > 1)
        .unwrap()
        .logical_document_id
        .clone()
        .unwrap();
    assert!(
        listed_first
            .documents
            .iter()
            .filter(|d| d.logical_document_id.as_ref() == Some(&guide_id))
            .count()
            >= 2
    );

    let second = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("idempotent second sync");
    assert_eq!(second.scanned_files, 2);
    assert_eq!(second.created_documents, 0);
    assert_eq!(second.updated_documents, 0);
    assert_eq!(second.unchanged_documents, 2);
    assert_eq!(second.transactions_committed, 0);

    fs::write(
        &guide_path,
        "# Shrunk Guide\nSingle_part_shrunk_marker replaces prior parts.",
    )
    .expect("shrink guide to single part");
    let third = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("shrink sync");
    assert_eq!(third.created_documents, 0);
    assert_eq!(third.updated_documents, 1);
    assert_eq!(third.unchanged_documents, 1);

    let listed_shrunk = runtime
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: Some(EvidenceDocumentScope::SpaceShared),
            collection_id: Some("shared_docs".to_string()),
            logical_document_id: Some(guide_id),
            include_expired: false,
            cursor: None,
            limit: 64,
        })
        .expect("list shrunk guide");
    assert_eq!(listed_shrunk.total_matched, 1);

    fs::remove_file(&faq_path).expect("delete faq.txt locally");
    cfg.prune_missing = true;
    let fourth = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("prune deleted file");
    assert_eq!(fourth.scanned_files, 1);
    assert_eq!(fourth.unchanged_documents, 1);
    assert_eq!(fourth.pruned_documents, 1);
    assert_eq!(fourth.pruned_parts, 1);

    let recalled_shrunk = runtime
        .recall(MemoryRecallRequest {
            query: "Single_part_shrunk_marker".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("recall shrunk guide");
    assert_eq!(recalled_shrunk.delivery_report.rendered_capsules.len(), 1);

    let recalled_deleted = runtime
        .recall(MemoryRecallRequest {
            query: "Temporary_faq_delete_target".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .expect("recall deleted faq");
    assert!(recalled_deleted
        .delivery_report
        .rendered_capsules
        .is_empty());
}

#[test]
fn local_knowledge_sync_preserves_non_local_docs_in_collection_and_rejects_zero_validity() {
    let root = TempDirGuard::new("preserve-nonlocal");
    let kb_dir = root.0.join("docs");
    fs::create_dir_all(&kb_dir).expect("create docs dir");
    fs::write(
        kb_dir.join("synced.txt"),
        "Synced_file_marker stays managed.",
    )
    .expect("write synced file");

    let profile = support::host_test_profile();
    let platform = support::open_memory_store(
        bm_sdk::StoreBackendConfig::sqlite(root.0.join("sync_preserve.db"), profile)
            .expect("sqlite config"),
    )
    .expect("open sqlite store");
    let registry =
        SubjectRegistry::single_agent_default("owner-default", "agent-k4").expect("registry");
    let runtime = build_scoped_runtime(
        platform,
        "agent-k4",
        "chat-preserve",
        registry,
        true,
        1_800_000_000,
    );

    let source_locator = "api://manual/kb-entry".to_string();
    let canonical_group = bm_core::memory::canonical_recall_evidence_group("k4:api-manual-entry");
    let body = "Non_local_api_doc_must_never_be_pruned by directory sync.";
    let chunks = vec![bm_sdk::GovernedEvidenceDocumentChunk {
        identity: "section:main".to_string(),
        ordinal: 0,
        body: body.to_string(),
    }];
    runtime
        .write(bm_sdk::MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![bm_sdk::MemoryEvidenceDocumentMutation::Upsert {
                draft: Box::new(bm_sdk::GovernedEvidenceDocumentDraft {
                    memory_space_id: default_memory_space_id("owner-default"),
                    mounted_subject_id: default_agent_subject_id("agent-k4"),
                    document_id: "api:manual:entry".to_string(),
                    scope: EvidenceDocumentScope::SubjectPrivate,
                    collection_id: Some("shared_docs".to_string()),
                    logical_document_id: Some("api:manual:logical".to_string()),
                    part_index: Some(1),
                    part_count: Some(1),
                    valid_from: None,
                    valid_until: None,
                    source_kind: bm_sdk::GovernedEvidenceDocumentSourceKind::Api,
                    source_locator: source_locator.clone(),
                    canonical_evidence_group: canonical_group.clone(),
                    evidence_family_group: None,
                    source_revision: 1,
                    body: body.to_string(),
                    content_digest: bm_sdk::governed_evidence_document_content_digest(
                        &source_locator,
                        &canonical_group,
                        None,
                        body,
                        &chunks,
                    ),
                    chunks,
                    authority: bm_sdk::MemoryEvidenceAuthority::ExternalContent,
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    observed_at: 1_800_000_000,
                }),
            }],
        })
        .expect("seed non-local API doc in same collection");

    let mut cfg = LocalKnowledgeSyncConfig::new(&kb_dir, "shared_docs");
    cfg.prune_missing = true;
    let first = runtime
        .sync_local_knowledge_directory(&cfg)
        .expect("sync with prune_missing=true");
    assert_eq!(first.pruned_documents, 0);

    let after = runtime
        .list_evidence_documents(MemoryEvidenceDocumentListRequest {
            memory_space_id: default_memory_space_id("owner-default"),
            scope: Some(EvidenceDocumentScope::SubjectPrivate),
            collection_id: Some("shared_docs".to_string()),
            logical_document_id: None,
            include_expired: true,
            cursor: None,
            limit: 16,
        })
        .expect("list docs after sync");
    assert!(after
        .documents
        .iter()
        .any(|d| d.document_id == "api:manual:entry"));
    assert!(after.documents.iter().any(|d| d.source_kind
        == bm_sdk::GovernedEvidenceDocumentSourceKind::File
        && d.logical_document_id
            .as_deref()
            .is_some_and(|id| id.ends_with(":path:synced.txt"))));

    let mut zero_cfg = LocalKnowledgeSyncConfig::new(&kb_dir, "shared_docs");
    zero_cfg.valid_from = Some(0);
    assert!(runtime.sync_local_knowledge_directory(&zero_cfg).is_err());
}

#[test]
fn local_sync_scopes_pruning_to_one_root_and_retains_unreadable_paths() {
    let root = TempDirGuard::new("root-ownership");
    let first = root.0.join("first");
    let second = root.0.join("second");
    for dir in [&first, &second] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(first.join("a.md"), "first root").unwrap();
    fs::write(first.join("b.md"), "only in first").unwrap();
    fs::write(second.join("a.md"), "second root").unwrap();
    let store = support::open_memory_store(
        bm_sdk::StoreBackendConfig::sqlite(root.0.join("roots.db"), support::host_test_profile())
            .unwrap(),
    )
    .unwrap();
    let runtime = build_scoped_runtime(
        store,
        "agent-k4",
        "chat-roots",
        SubjectRegistry::single_agent_default("owner-default", "agent-k4").unwrap(),
        true,
        1_800_000_000,
    );
    let mut cfg = LocalKnowledgeSyncConfig::new(&first, "same");
    cfg.prune_missing = true;
    let sync =
        |cfg: &LocalKnowledgeSyncConfig| runtime.sync_local_knowledge_directory(cfg).unwrap();
    assert_eq!(sync(&cfg).created_documents, 2);
    cfg.root_dir = second;
    let changed = sync(&cfg);
    assert_eq!(
        (
            changed.created_documents,
            changed.updated_documents,
            changed.pruned_documents
        ),
        (1, 0, 0)
    );
    cfg.root_dir = first.join(".");
    assert_eq!(sync(&cfg).unchanged_documents, 2);
    fs::write(first.join("a.md"), "").unwrap();
    fs::remove_file(first.join("b.md")).unwrap();
    let partial = sync(&cfg);
    assert_eq!(partial.skipped_unavailable, ["a.md"]);
    assert_eq!(
        (
            partial.retained_unverified_documents,
            partial.pruned_documents
        ),
        (1, 1)
    );
    #[cfg(unix)]
    {
        fs::remove_file(first.join("a.md")).unwrap();
        std::os::unix::fs::symlink("missing", first.join("a.md")).unwrap();
        let linked = sync(&cfg);
        assert_eq!(linked.skipped_symlinks, ["a.md"]);
        assert_eq!(
            (
                linked.retained_unverified_documents,
                linked.pruned_documents
            ),
            (1, 0)
        );
        fs::remove_file(first.join("a.md")).unwrap();
    }
    fs::write(first.join("a.md"), "first root").unwrap();
    assert_eq!(sync(&cfg).unchanged_documents, 1);
}

#[test]
fn local_sync_rejects_api_takeover_even_with_file_kind_and_known_locator() {
    use bm_sdk::{
        GovernedEvidenceDocumentSourceKind as Source, MemoryEvidenceDocumentMutation as Mutation,
        MemoryWriteRequest,
    };
    let root = TempDirGuard::new("ownership");
    let kb = root.0.join("docs");
    fs::create_dir(&kb).unwrap();
    let path = kb.join("notes.md");
    fs::write(&path, "keep these original notes").unwrap();
    let runtime = build_scoped_runtime(
        support::empty_store_platform(support::host_test_profile()),
        "agent-k4",
        "ownership",
        SubjectRegistry::single_agent_default("owner-default", "agent-k4").unwrap(),
        true,
        1_800_000_000,
    );
    let mut cfg = LocalKnowledgeSyncConfig::new(&kb, "knowledge");
    cfg.prune_missing = true;
    let sync = || runtime.sync_local_knowledge_directory(&cfg).unwrap();
    assert_eq!(sync().created_documents, 1);
    let list = || {
        runtime
            .list_evidence_documents(MemoryEvidenceDocumentListRequest {
                memory_space_id: runtime.memory_space_id().to_owned(),
                scope: Some(cfg.scope),
                collection_id: Some(cfg.collection_id.clone()),
                logical_document_id: None,
                include_expired: true,
                cursor: None,
                limit: 32,
            })
            .unwrap()
            .documents
    };
    let before = list();
    let doc = &before[0];
    let logical = doc.logical_document_id.clone().unwrap();
    for (kind, id, index) in [
        (Source::Api, "external".to_owned(), 2),
        (Source::File, format!("{logical}#p0002"), 2),
        (Source::File, doc.document_id.clone(), 1),
    ] {
        let source_locator = if kind == Source::Api {
            format!("api://{id}")
        } else {
            format!("local-knowledge://{id}")
        };
        let canonical_evidence_group =
            bm_core::memory::canonical_recall_evidence_group(&format!("local_knowledge:{logical}"));
        let body = "untrusted override".to_string();
        let chunks = vec![bm_sdk::GovernedEvidenceDocumentChunk {
            identity: "section:000".into(),
            ordinal: 0,
            body: body.clone(),
        }];
        let draft = bm_sdk::GovernedEvidenceDocumentDraft {
            memory_space_id: doc.memory_space_id.clone(),
            mounted_subject_id: doc.mounted_subject_id.clone(),
            scope: cfg.scope,
            collection_id: Some(cfg.collection_id.clone()),
            logical_document_id: Some(logical.clone()),
            document_id: id,
            part_index: Some(index),
            part_count: Some(index),
            source_kind: kind,
            source_revision: 2,
            content_digest: bm_sdk::governed_evidence_document_content_digest(
                &source_locator,
                &canonical_evidence_group,
                None,
                &body,
                &chunks,
            ),
            body,
            chunks,
            source_locator,
            canonical_evidence_group,
            evidence_family_group: None,
            valid_from: None,
            valid_until: None,
            authority: bm_sdk::MemoryEvidenceAuthority::WorldObservation,
            privacy: cfg.privacy,
            observed_at: 1_800_000_000,
        };
        let err = runtime
            .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                mutations: vec![Mutation::Upsert {
                    draft: Box::new(draft),
                }],
            })
            .unwrap_err();
        assert_eq!(err.stage(), "evidence_document_ownership");
    }
    assert!(runtime
        .write(MemoryWriteRequest::GovernedEvidenceDocuments {
            mutations: vec![Mutation::Delete {
                owner: bm_sdk::GovernedOwnerRevisionRef::try_new(
                    doc.owner_ref.clone(),
                    doc.owner_revision
                )
                .unwrap(),
                scope: cfg.scope
            }]
        })
        .is_err());
    assert!(runtime
        .replace_logical_evidence_document(bm_sdk::MemoryLogicalEvidenceDocumentReplaceRequest {
            memory_space_id: doc.memory_space_id.clone(),
            scope: cfg.scope,
            collection_id: Some(cfg.collection_id.clone()),
            logical_document_id: logical,
            parts: vec![],
        })
        .is_err());
    assert_eq!(list(), before);
    assert_eq!(sync().unchanged_documents, 1);
    fs::remove_file(path).unwrap();
    assert_eq!(sync().pruned_parts, 1);
    assert_eq!(sync().pruned_parts, 0);
}
