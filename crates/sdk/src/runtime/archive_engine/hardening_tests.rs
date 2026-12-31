//! Stage S-3a-3b hardening regression tests covering every pre-deletion audit gap:
//! - CRITICAL #1: `PerDocumentPrivacyClass` + mixed-root preservation + `archive_swap` private guard
//! - CRITICAL #2: dependency-expanded rows replaced cleanly without UNIQUE constraint failure
//! - CRITICAL #3: `ExcludePrivate` mounted import with live settled transcripts
//! - CRITICAL #4: `SubjectAuthorityRoot` bootstrap on restore + `stale_subject_authority` fence
//! - CRITICAL #5: `source_dependents` rebuild for non-default spaces & `Terminated` LTM heads
//! - HIGH #1: live hidden-owner events preserved & `event_outside_current_disclosure` rejected
//! - HIGH #2: generation-locked export publish (`run_sqlite_if_generation_matches`)
//! - HIGH #3: orphan detection, open-turn ban, and duplicate stream address rejection
//! - MEDIUM #1/#2 & LOW #1/#5: facet/graph strictness, `privacy_redactions`, error codes, Conflict

use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::Path;

use bm_core::memory::{
    build_long_term_memory_facet_index_doc, canonical_recall_evidence_group,
    governed_evidence_document_content_digest, governed_evidence_source_ref_from_document,
    long_term_version_head_key, long_term_version_material_key, memory_facet_manifest_key,
    plan_governed_evidence_document_upsert, plan_long_term_memory_upsert,
    scoped_governed_evidence_document_key, scoped_memory_facet_owner_storage_key,
    EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, LongTermMemoryDraft, LongTermMemoryEntryPlan,
    LongTermMemoryHeadManifest, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryRetainedRevisionDigest, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, MemoryEvidenceAuthority, MemoryFacetIndexManifest,
    MemoryFacetOwnerVersion, MemoryFacetPostingDoc, MemoryFacetPostingRevision,
    MemoryMutationOperationKind, MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
    SubjectRegistry, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE,
};
use bm_core::ErrorClass;
use serde_json::{json, Value};

use crate::ops::{MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
use crate::runtime::recall_store::manifests::{
    json_sha256, recall_owner_scope_binding_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, RecallOwnerScopeBinding,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
};
use crate::runtime::scoped_adapters::maintenance_hook::SdkDomainMaintenanceHook;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::storage::archive::{
    per_document_json_included_in_archive, validate_archive_json_namespace,
};
use crate::storage::config::StoreBackendConfig;
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::sqlite::archive_swap::ExactScopeSwapSpec;
use crate::storage::types::{Mutation, WriteBatch};
use crate::storage::MemoryStorage;

use super::closure_rebuild::rebuild_projected_facet_closure;
use super::graph_and_manifest_rebuild::rebuild_projected_graph_closure;
use super::portable_ops::{export_memory_space, import_memory_space};
use super::stream_export::export_memory_space_stream_impl;
use super::stream_import::{import_memory_space_stream, restore_memory_space_stream_to_new_sqlite};
use super::tests::{
    make_event, make_receipt, native_profile, seed_visual_episode, subj_scope, temp_dir,
};
use super::types::{
    empty_v37_snapshot, governed_scope_archive_root_from_snapshot, ArchiveDataRow, ArchiveJsonRow,
    CleanScopedArchive,
};
use super::wire;

fn open_sql(path: &Path, mode: SqliteJournalMode) -> ScopedStoragePlatform {
    let cfg = StoreBackendConfig::sqlite(path, native_profile())
        .unwrap()
        .with_sqlite_journal_mode(mode);
    ScopedStoragePlatform::from_storage(MemoryStorage::open(cfg).unwrap()).unwrap()
}

fn make_evidence(
    space: &str,
    subject: &str,
    doc_id: &str,
    privacy: MemoryPrivacyClass,
) -> (
    GovernedEvidenceDocument,
    bm_core::memory::GovernedEvidenceSourceRef,
) {
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "c1".into(),
        ordinal: 0,
        body: format!("body-{doc_id}"),
    }];
    let body = format!("body-{doc_id}");
    let loc = format!("notes/{doc_id}.md");
    let group = canonical_recall_evidence_group("grp-h");
    let digest = governed_evidence_document_content_digest(&loc, &group, None, &body, &chunks);
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.into(),
        mounted_subject_id: subject.into(),
        document_id: doc_id.into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: loc,
        canonical_evidence_group: group,
        evidence_family_group: None,
        source_revision: 1,
        body,
        chunks,
        content_digest: digest,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy,
        observed_at: 1_700_000_000,
    };
    let doc = match plan_governed_evidence_document_upsert(None, &draft, 1_700_000_000, 1) {
        GovernedEvidenceDocumentPlan::Created(d) => d,
        other => panic!("expected Created, got {other:?}"),
    };
    let claim = governed_evidence_source_ref_from_document(&doc).unwrap();
    (doc, claim)
}

fn make_ltm(
    space: &str,
    topic: &str,
    content: &str,
    privacy: MemoryPrivacyClass,
) -> (
    LongTermMemoryVersionMaterial,
    LongTermMemoryHeadManifest,
    bm_core::memory::MemoryFacetIndexDoc,
) {
    let ts = 1_700_000_000;
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
        content: content.into(),
        keywords: vec!["hardening".into()],
        privacy,
        source_chat_id: Some("chat-1".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![format!("cite:{topic}")],
        canonical_entities: vec![],
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: Some(1),
        governed_evidence_refs: vec![],
    };
    let entry = match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected Created/Updated, got {other:?}"),
    };
    let mat = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        ts,
        None,
        vec![],
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: mat.owner_ref.clone(),
        current_revision: mat.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: mat.owner_revision,
            content_digest: mat.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let facet =
        build_long_term_memory_facet_index_doc(&entry, space, vec![space.into()], 1).unwrap();
    (mat, head, facet)
}

fn ev_key(space: &str, doc: &GovernedEvidenceDocument) -> String {
    scoped_governed_evidence_document_key(space, &doc.document_id).unwrap()
}

fn seed_evidence_closure(
    p: &ScopedStoragePlatform,
    space: &str,
    subject: &str,
    docs: &[(
        GovernedEvidenceDocument,
        bm_core::memory::GovernedEvidenceSourceRef,
    )],
) {
    let mut batch = WriteBatch::new("seed-ev");
    let mut bindings = Vec::new();
    for (doc, claim) in docs {
        let ok = ev_key(space, doc);
        let ck = claim.physical_key.clone();
        bindings.push(GovernedEvidenceOwnerClaimBinding::from_document_claim(doc, claim).unwrap());
        batch.mutations.push(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: ok,
            value: serde_json::to_value(doc).unwrap(),
        });
        batch.mutations.push(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
            key: ck,
            value: serde_json::to_value(claim).unwrap(),
        });
    }
    let manifest =
        GovernedEvidenceSourceClaimManifest::build(space, subject, bindings, 1024).unwrap();
    batch.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: manifest.physical_key.clone(),
        value: serde_json::to_value(&manifest).unwrap(),
    });
    p.storage().commit(batch).unwrap();
    let deps = p
        .storage()
        .with_snapshot(|s| {
            super::target_reconcile::plan_restore_source_dependents_in_snapshot(
                s,
                &subj_scope(space, subject),
                "seed-ev-deps",
            )
        })
        .unwrap();
    if !deps.is_empty() {
        let mut dep_batch = WriteBatch::new("seed-ev-deps");
        for (ns, key, value) in deps {
            dep_batch.mutations.push(Mutation::PutJson {
                namespace: ns,
                key,
                value,
            });
        }
        p.storage().commit(dep_batch).unwrap();
    }
}

#[test]
fn critical1_per_document_privacy_allows_public_and_blocks_private_at_swap() {
    let dir = temp_dir("crit1-perdoc");
    let space = "space:custom-owner";
    let subject = "agent:a";
    let (pub_ev, pub_cl) = make_evidence(
        space,
        subject,
        "ev-pub",
        MemoryPrivacyClass::SharedWithSubject,
    );
    let (mut priv_ev, _) = make_evidence(
        space,
        subject,
        "ev-priv",
        MemoryPrivacyClass::SharedWithSubject,
    );
    priv_ev.privacy = MemoryPrivacyClass::PrivateGarden;
    let _ = governed_evidence_source_ref_from_document(&priv_ev).unwrap();

    assert!(validate_archive_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, false).is_ok());
    assert!(per_document_json_included_in_archive(
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &serde_json::to_value(&pub_ev).unwrap(),
        false,
    )
    .unwrap());
    assert!(!per_document_json_included_in_archive(
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &serde_json::to_value(&priv_ev).unwrap(),
        false,
    )
    .unwrap());

    let src = open_sql(&dir.join("src.db"), SqliteJournalMode::Wal);
    seed_evidence_closure(&src, space, subject, &[(pub_ev.clone(), pub_cl.clone())]);
    let arc_pub = dir.join("pub.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        &arc_pub,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();

    let dst = open_sql(&dir.join("dst.db"), SqliteJournalMode::Wal);
    seed_evidence_closure(&dst, space, subject, &[(pub_ev.clone(), pub_cl.clone())]);
    import_memory_space_stream(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        &arc_pub,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(dst
        .storage()
        .get_json(
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            &ev_key(space, &pub_ev)
        )
        .unwrap()
        .is_some());
    assert!(dst
        .storage()
        .get_json(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE, &pub_cl.physical_key)
        .unwrap()
        .is_some());

    // Direct archive_swap guard MUST reject smuggling a private row in ExcludePrivate mode.
    let evil_path = dir.join("evil.db");
    let evil = open_sql(&evil_path, SqliteJournalMode::DeleteStrict);
    evil.storage()
        .commit(WriteBatch::new("evil").with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: "evil-priv".into(),
            value: serde_json::to_value(&priv_ev).unwrap(),
        }))
        .unwrap();
    drop(evil);
    let gen = dst.storage().with_snapshot(|s| s.generation()).unwrap();
    assert!(dst
        .storage()
        .replace_exact_scope_from_staged_sqlite(
            &evil_path,
            &ExactScopeSwapSpec {
                include_private: false,
                expected_generation: gen,
                expected_subject_authority: None,
                delete_json: &[],
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn critical2_dependency_expanded_bindings_replace_without_unique_conflict() {
    let dir = temp_dir("crit2-bindings");
    let space = "space:bind";
    let subject = "agent:b";
    let src = open_sql(&dir.join("src.db"), SqliteJournalMode::Wal);
    let dst = open_sql(&dir.join("dst.db"), SqliteJournalMode::Wal);
    let (ev_pub, cl_pub) = make_evidence(
        space,
        subject,
        "ev-1",
        MemoryPrivacyClass::SharedWithSubject,
    );
    seed_evidence_closure(&src, space, subject, &[(ev_pub.clone(), cl_pub.clone())]);
    seed_evidence_closure(&dst, space, subject, &[(ev_pub.clone(), cl_pub.clone())]);

    let owner_key = ev_key(space, &ev_pub);
    let owner_val = serde_json::to_value(&ev_pub).unwrap();
    let sha = json_sha256(&owner_val, "test").unwrap();
    let bkey =
        recall_owner_scope_binding_key("json", GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &owner_key)
            .unwrap();
    let binding = RecallOwnerScopeBinding::build(
        space,
        subject,
        "json",
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &owner_key,
        &sha,
    )
    .unwrap();
    for p in [&src, &dst] {
        p.storage()
            .commit(
                WriteBatch::new("seed-bind").with_mutation(Mutation::PutJson {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into(),
                    key: bkey.clone(),
                    value: serde_json::to_value(&binding).unwrap(),
                }),
            )
            .unwrap();
    }
    let arc = dir.join("bind.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    import_memory_space_stream(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(dst
        .storage()
        .get_json(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &bkey)
        .unwrap()
        .is_some());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn critical4_restore_bootstraps_authority_and_import_fences_stale_authority() {
    let dir = temp_dir("crit4-auth");
    let space = "space:custom-auth";
    let subject = "agent:auth";
    let reg = SubjectRegistry::single_agent_default_with_subject(
        "custom-auth",
        "auth-agent",
        None,
        subject,
    )
    .unwrap();
    let src = open_sql(&dir.join("src.db"), SqliteJournalMode::Wal);
    let root = src.initialize_subject_registry(reg.clone()).unwrap();
    let src = src.with_subject_authority(Some(std::sync::Arc::new(root)));
    let (ev, cl) = make_evidence(
        space,
        subject,
        "ev-auth",
        MemoryPrivacyClass::SharedWithSubject,
    );
    seed_evidence_closure(&src, space, subject, &[(ev, cl)]);

    let arc = dir.join("auth.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();

    let restored_path = dir.join("restored.db");
    restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc,
        &restored_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let restored = open_sql(&restored_path, SqliteJournalMode::Wal);
    assert!(SubjectAuthorityStore::new(restored.storage().clone())
        .read_root(space)
        .unwrap()
        .is_some());
    assert_eq!(
        restored
            .storage()
            .list_json_prefix(PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, "")
            .unwrap()
            .len(),
        1
    );
    let budget = restored.storage().runtime_budget(1_700_000_001);
    let hook = SdkDomainMaintenanceHook::from_runtime_budget(&budget);
    assert!(restored
        .storage()
        .verify_sqlite(Some(&hook))
        .unwrap()
        .is_valid());

    // Rotate live authority and verify mounted streaming import fails with stale_subject_authority.
    let dst = open_sql(&dir.join("dst.db"), SqliteJournalMode::Wal);
    let r1 = dst.initialize_subject_registry(reg.clone()).unwrap();
    let dst_stale = dst.with_subject_authority(Some(std::sync::Arc::new(r1.clone())));
    let mut reg2 = reg;
    reg2.upsert_subject(bm_core::memory::SubjectDescriptor::agent_persona(
        "agent:rotated",
        "Rotated",
    ))
    .unwrap();
    let _r2 = dst.compare_exchange_subject_registry(&r1, reg2).unwrap();
    let err = import_memory_space_stream(
        &dst_stale,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("stale_subject_authority"),
        "expected stale_subject_authority, got: {err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn high1_exclude_private_preserves_hidden_events_and_rejects_withdrawn_public_event() {
    let dir = temp_dir("high1-events");
    let space = "space:evh";
    let subject = "agent:evh";
    let (pub_ltm, pub_head, pub_facet) = make_ltm(
        space,
        "pub-topic",
        "public fact",
        MemoryPrivacyClass::SharedWithSubject,
    );
    let (priv_ltm, priv_head, priv_facet) = make_ltm(
        space,
        "priv-topic",
        "private fact",
        MemoryPrivacyClass::PrivateGarden,
    );

    let dst = open_sql(&dir.join("dst.db"), SqliteJournalMode::Wal);
    let scope_m = LongTermMemoryVersionScopeManifest::build(
        space,
        space,
        1,
        &[pub_head.clone(), priv_head.clone()],
        &[pub_ltm.clone(), priv_ltm.clone()],
        &[],
        &[],
        8,
        &[],
    )
    .unwrap();
    let priv_head_key = long_term_version_head_key(space, space, &priv_head.owner_ref).unwrap();
    let pub_head_key = long_term_version_head_key(space, space, &pub_head.owner_ref).unwrap();
    let priv_mat_key =
        long_term_version_material_key(space, space, &priv_ltm.owner_ref, 1).unwrap();
    let pub_mat_key = long_term_version_material_key(space, space, &pub_ltm.owner_ref, 1).unwrap();
    let pub_fk = scoped_memory_facet_owner_storage_key(space, space, &pub_facet.owner_ref).unwrap();
    let priv_fk =
        scoped_memory_facet_owner_storage_key(space, space, &priv_facet.owner_ref).unwrap();
    let fmk = memory_facet_manifest_key(space, space).unwrap();
    let fmanifest = MemoryFacetIndexManifest {
        schema_version: 1,
        memory_space_id: space.into(),
        subject_id: space.into(),
        owner_doc_count: 2,
        posting_doc_count: 0,
        revision: 1,
        owner_versions: vec![
            MemoryFacetOwnerVersion {
                owner_ref: pub_facet.owner_ref.clone(),
                owner_revision: pub_facet.owner_revision,
                facet_index_revision: pub_facet.facet_index_revision,
            },
            MemoryFacetOwnerVersion {
                owner_ref: priv_facet.owner_ref.clone(),
                owner_revision: priv_facet.owner_revision,
                facet_index_revision: priv_facet.facet_index_revision,
            },
        ],
        posting_revisions: vec![],
    };
    let hidden_ev = make_event(
        "ev-hidden-priv",
        space,
        subject,
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &priv_mat_key,
    );
    dst.storage()
        .commit(
            WriteBatch::new("seed-dst-mixed")
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_m.physical_key.clone(),
                    value: serde_json::to_value(&scope_m).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: pub_head_key,
                    value: serde_json::to_value(&pub_head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: priv_head_key,
                    value: serde_json::to_value(&priv_head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: pub_mat_key,
                    value: serde_json::to_value(&pub_ltm).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: priv_mat_key.clone(),
                    value: serde_json::to_value(&priv_ltm).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_FACET_INDEX_NAMESPACE.into(),
                    key: pub_fk,
                    value: serde_json::to_value(&pub_facet).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_FACET_INDEX_NAMESPACE.into(),
                    key: priv_fk,
                    value: serde_json::to_value(&priv_facet).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_FACET_POSTING_NAMESPACE.into(),
                    key: fmk,
                    value: serde_json::to_value(&fmanifest).unwrap(),
                })
                .with_mutation(Mutation::AppendEvent(hidden_ev)),
        )
        .unwrap();
    let deps = dst
        .storage()
        .with_snapshot(|s| {
            super::target_reconcile::plan_restore_source_dependents_in_snapshot(
                s,
                &subj_scope(space, subject),
                "seed-dst-deps",
            )
        })
        .unwrap();
    let mut dep_batch = WriteBatch::new("seed-dst-deps");
    for (ns, key, value) in deps {
        dep_batch.mutations.push(Mutation::PutJson {
            namespace: ns,
            key,
            value,
        });
    }
    dst.storage().commit(dep_batch).unwrap();

    // MEDIUM #2: IncludePrivate structural drops = 0; ExcludePrivate counts hidden LTM closure.
    let exp_priv = export_memory_space(
        &dst,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        None,
    )
    .unwrap();
    assert_eq!(exp_priv.privacy_redactions, 0);
    let exp_pub = export_memory_space(
        &dst,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .unwrap();
    assert!(exp_pub.privacy_redactions >= 2);

    // Re-importing the public projection MUST preserve the hidden event in dst.
    import_memory_space(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        exp_pub.archive.clone(),
        None,
    )
    .unwrap();
    let events = dst.storage().with_snapshot(|s| s.read_events()).unwrap();
    assert!(events.iter().any(|e| e.event_id == "ev-hidden-priv"));
    assert!(dst
        .storage()
        .get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &priv_mat_key)
        .unwrap()
        .is_some());

    // Incoming public event targeting the hidden LTM address MUST be rejected!
    let mut bad_arch = exp_pub.archive;
    bad_arch.snapshot.events.push(make_event(
        "ev-bad-hidden-addr",
        space,
        subject,
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &priv_mat_key,
    ));
    bad_arch.root = governed_scope_archive_root_from_snapshot(
        &bad_arch.snapshot,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    )
    .unwrap();
    let err = import_memory_space(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        bad_arch,
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("event_outside_current_disclosure"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn high2_generation_lock_and_high3_orphan_duplicate_and_low_codes() {
    let dir = temp_dir("high23");
    let space = "space:h23";
    let subject = "agent:h23";
    let src = open_sql(&dir.join("src.db"), SqliteJournalMode::Wal);
    let gen0 = src.storage().with_snapshot(|s| s.generation()).unwrap();
    src.storage()
        .commit(WriteBatch::new("bump").with_mutation(Mutation::PutJson {
            namespace: "world_sense".into(),
            key: "k1".into(),
            value: json!({"v": 1}),
        }))
        .unwrap();
    let mut published = false;
    let err = src
        .storage()
        .run_sqlite_if_generation_matches(gen0, || {
            published = true;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.class(), Some(ErrorClass::Conflict));
    assert!(!published);

    // LOW #5: cross-scope event_id collision in archive_swap returns ErrorClass::Conflict.
    let ev_a = make_event("ev-collide", space, subject, "world_sense", "k1");
    src.storage()
        .commit(WriteBatch::new("seed-ev").with_mutation(Mutation::AppendEvent(ev_a.clone())))
        .unwrap();
    let staged_p = dir.join("staged-collide.db");
    let staged = open_sql(&staged_p, SqliteJournalMode::DeleteStrict);
    staged
        .storage()
        .commit(WriteBatch::new("seed-ev-2").with_mutation(Mutation::AppendEvent(ev_a)))
        .unwrap();
    drop(staged);
    let gen1 = src.storage().with_snapshot(|s| s.generation()).unwrap();
    let c_err = src
        .storage()
        .replace_exact_scope_from_staged_sqlite(
            &staged_p,
            &ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen1,
                expected_subject_authority: None,
                delete_json: &[],
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .unwrap_err();
    assert_eq!(c_err.class(), Some(ErrorClass::Conflict));

    // HIGH #3: Duplicate (namespace, key) across stream batches fails with duplicate_archive_address.
    let dup_arc = dir.join("dup.bmscope");
    {
        let mut f = fs::File::create(&dup_arc).unwrap();
        let mut enc = wire::Encoder::new(&mut f).unwrap();
        let empty = empty_v37_snapshot();
        let root = governed_scope_archive_root_from_snapshot(
            &empty,
            subj_scope(space, subject),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
        )
        .unwrap();
        enc.control(
            &CleanScopedArchive {
                root,
                snapshot: empty,
            },
            1024 * 1024,
        )
        .unwrap();
        enc.start_documents(false).unwrap();
        let rcpt = make_receipt(
            "op-dup",
            space,
            subject,
            MemoryMutationOperationKind::Write,
            'd',
        );
        for _ in 0..2 {
            enc.document(
                &ArchiveDataRow::Json(ArchiveJsonRow {
                    namespace: bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key: rcpt.identity.storage_key(),
                    value: serde_json::to_value(&rcpt).unwrap(),
                }),
                1024 * 1024,
            )
            .unwrap();
        }
        enc.finish().unwrap();
        f.flush().unwrap();
    }
    let dup_err = restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &dup_arc,
        &dir.join("out-dup.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap_err();
    assert!(
        dup_err.to_string().contains("duplicate_archive_address"),
        "expected duplicate_archive_address, got: {dup_err}"
    );

    // HIGH #3: Orphan governed evidence doc rejected on portable import.
    let (ev_orphan, _) = make_evidence(
        space,
        subject,
        "ev-orphan",
        MemoryPrivacyClass::SharedWithSubject,
    );
    let mut snap = empty_v37_snapshot();
    snap.json
        .entry(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into())
        .or_default()
        .insert(
            ev_key(space, &ev_orphan),
            serde_json::to_value(&ev_orphan).unwrap(),
        );
    let root = governed_scope_archive_root_from_snapshot(
        &snap,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
    )
    .unwrap();
    let orphan_err = import_memory_space(
        &src,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        CleanScopedArchive {
            root,
            snapshot: snap,
        },
        None,
    )
    .unwrap_err();
    assert!(
        orphan_err.to_string().contains("orphan"),
        "expected orphan error, got: {orphan_err}"
    );

    // LOW #1: Control carrying records returns stream_control_contains_records.
    let bad_ctrl = dir.join("bad-ctrl.bmscope");
    {
        let mut f = fs::File::create(&bad_ctrl).unwrap();
        let mut enc = wire::Encoder::new(&mut f).unwrap();
        let mut s = empty_v37_snapshot();
        s.json
            .entry("world_sense".into())
            .or_default()
            .insert("k".into(), json!({"a": 1}));
        let root = governed_scope_archive_root_from_snapshot(
            &s,
            subj_scope(space, subject),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
        )
        .unwrap();
        enc.control(&CleanScopedArchive { root, snapshot: s }, 1024 * 1024)
            .unwrap();
        enc.finish().unwrap();
        f.flush().unwrap();
    }
    let ctrl_err = restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &bad_ctrl,
        &dir.join("out-ctrl.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap_err();
    assert!(
        ctrl_err
            .to_string()
            .contains("stream_control_contains_records"),
        "expected stream_control_contains_records, got: {ctrl_err}"
    );

    // MEDIUM #1: Facet cross-lane posting & graph manifest wrong scope fail closed.
    let (ltm_a, _, facet_a) = make_ltm(
        space,
        "t-a",
        "fact a",
        MemoryPrivacyClass::SharedWithSubject,
    );
    let mut bad_facet = empty_v37_snapshot();
    bad_facet
        .json
        .entry(MEMORY_FACET_INDEX_NAMESPACE.into())
        .or_default()
        .insert(
            scoped_memory_facet_owner_storage_key(space, space, &facet_a.owner_ref).unwrap(),
            serde_json::to_value(&facet_a).unwrap(),
        );
    let bad_pk = "facet-posting-cross-lane".to_string();
    let bad_posting = MemoryFacetPostingDoc {
        schema_version: 1,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        posting_key: bad_pk.clone(),
        revision: 1,
        owner_versions: vec![MemoryFacetOwnerVersion {
            owner_ref: ltm_a.owner_ref.clone(),
            owner_revision: 1,
            facet_index_revision: 1,
        }],
    };
    bad_facet
        .json
        .entry(MEMORY_FACET_POSTING_NAMESPACE.into())
        .or_default()
        .insert(bad_pk, serde_json::to_value(&bad_posting).unwrap());
    let fmk = memory_facet_manifest_key(space, space).unwrap();
    let fm = MemoryFacetIndexManifest {
        schema_version: 1,
        memory_space_id: space.into(),
        subject_id: space.into(),
        owner_doc_count: 1,
        posting_doc_count: 0,
        revision: 1,
        owner_versions: vec![MemoryFacetOwnerVersion {
            owner_ref: facet_a.owner_ref.clone(),
            owner_revision: 1,
            facet_index_revision: 1,
        }],
        posting_revisions: vec![MemoryFacetPostingRevision {
            posting_key: "dummy".into(),
            revision: 1,
        }],
    };
    bad_facet
        .json
        .entry(MEMORY_FACET_POSTING_NAMESPACE.into())
        .or_default()
        .insert(fmk, serde_json::to_value(&fm).unwrap());
    let retained = [facet_a.owner_ref].into_iter().collect();
    assert!(rebuild_projected_facet_closure(&mut bad_facet, space, subject, &retained).is_err());

    let mut bad_graph = empty_v37_snapshot();
    bad_graph
        .json
        .entry(bm_core::memory::MEMORY_GRAPH_MANIFEST_NAMESPACE.into())
        .or_default()
        .insert(
            "wrong-key".into(),
            json!({
                "schema_version": 1,
                "manifest_key": "wrong-key",
                "memory_space_id": "space:other",
                "mounted_subject_id": subject,
                "manifest_generation": 1,
                "revision": {"storage_key": "r", "content_digest": "d"},
                "node_memberships": [],
                "edge_memberships": [],
                "backlink_memberships": [],
                "recall_indexes": [],
                "manifest_digest": "d"
            }),
        );
    assert!(rebuild_projected_graph_closure(&mut bad_graph, space, subject, &retained).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn critical3_visual_lazy_blob_streaming_and_open_turn_rejected() {
    let dir = temp_dir("crit3-vis");
    let space = "space:tx";
    let subject = "agent:tx";
    let src = open_sql(&dir.join("src.db"), SqliteJournalMode::Wal);
    let _ = seed_visual_episode(
        &src,
        space,
        subject,
        "src-v",
        "ep-v",
        b"\xff\xd8\xff\xe0img-lazy",
    );
    let arc_vis = dir.join("vis.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc_vis,
        true,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let vis_out = dir.join("vis-restored.db");
    restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc_vis,
        &vis_out,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert_eq!(
        open_sql(&vis_out, SqliteJournalMode::Wal)
            .storage()
            .with_snapshot(|s| s.list_blob_keys_prefix(
                crate::runtime::perception_store::PERCEPTION_MEDIA_NAMESPACE,
                ""
            ))
            .unwrap()
            .len(),
        1
    );

    // CRITICAL #3: ExcludePrivate mounted import must NOT run transcript non-regression against
    // live settled transcripts, and must preserve them untouched.
    let dst_tx = open_sql(&dir.join("dst-tx.db"), SqliteJournalMode::Wal);
    let hk = super::tests::seed_settled_turn(&dst_tx, space, subject, "conv-1", "t-1", 1, "hello");
    let src_empty = open_sql(&dir.join("src-empty.db"), SqliteJournalMode::Wal);
    let arc_empty = dir.join("empty-pub.bmscope");
    export_memory_space_stream_impl(
        &src_empty,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        &arc_empty,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    import_memory_space_stream(
        &dst_tx,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        &arc_empty,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(dst_tx
        .storage()
        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &hk)
        .unwrap()
        .is_some());

    // IncludePrivate settled-transcript stream export + restore roundtrip without keyring leakage.
    let arc_tx = dir.join("tx-priv.bmscope");
    export_memory_space_stream_impl(
        &dst_tx,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc_tx,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let tx_out = dir.join("tx-restored.db");
    restore_memory_space_stream_to_new_sqlite(
        &dst_tx,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc_tx,
        &tx_out,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let restored_tx = open_sql(&tx_out, SqliteJournalMode::Wal);
    assert!(restored_tx
        .storage()
        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &hk)
        .unwrap()
        .is_some());
    // Restore bootstraps a fresh local query keyring rather than leaking the source keyring.
    let src_kr = dst_tx
        .storage()
        .with_snapshot(|s| {
            s.list_json_prefix(
                crate::storage::schema::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                "",
            )
        })
        .unwrap();
    let restored_kr = restored_tx
        .storage()
        .with_snapshot(|s| {
            s.list_json_prefix(
                crate::storage::schema::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                "",
            )
        })
        .unwrap();
    assert_eq!(restored_kr.len(), 1);
    assert_ne!(restored_kr, src_kr);

    // HIGH #3: open turn header inside archive snapshot is rejected by open_turn_forbidden_in_archive.
    let mut open_snap = empty_v37_snapshot();
    let conv_key = bm_core::memory::ConversationKey::new(space, "cli", "chat-1").unwrap();
    let open_key =
        bm_core::memory::TranscriptTurnHeader::storage_key_for(&conv_key, subject, "t-open");
    open_snap
        .json
        .entry(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into())
        .or_default()
        .insert(open_key, Value::Object(serde_json::Map::new()));
    assert!(super::snapshot_verify::reject_open_turns_in_snapshot(
        &super::snapshot_verify::SnapshotRefView::new(&open_snap)
    )
    .is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn red_team_r1_h1_h2_h3_m1_regressions() {
    use crate::runtime::recall_store::index::{
        ActiveTaskRunByChatIndex, ConversationTranscriptAuxManifest, RecallIndexAddress,
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
    };
    use crate::runtime::transcript_store::keys::scoped_task_run_key;
    use sha2::{Digest, Sha256};

    let dir = temp_dir("rt-r1-h123");
    let space = "space:rtr1";
    let subject = "agent:a";
    let other_subject = "agent:b";

    // H1: Existing LTM revision advance (rev 1 -> rev 2) via stream import updates source_dependents.
    let ts1 = 1_700_000_000;
    let ts2 = 1_700_000_100;
    let draft1 = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "topic-h1".into(),
        content: "content-v1".into(),
        keywords: vec!["h1".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-1".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["cite:h1".into()],
        canonical_entities: vec![],
        evidence_count: Some(1),
        observed_at: Some(ts1),
        source_revision: Some(1),
        governed_evidence_refs: vec![],
    };
    let entry1 = match plan_long_term_memory_upsert(None, &draft1, ts1, None) {
        LongTermMemoryEntryPlan::Created(e) => e,
        other => panic!("expected Created, got {other:?}"),
    };
    let mat1 = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry1,
        ts1,
        None,
        vec![],
    )
    .unwrap();
    let head1 = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: mat1.owner_ref.clone(),
        current_revision: mat1.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: mat1.owner_revision,
            content_digest: mat1.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let mut draft2 = draft1.clone();
    draft2.content = "content-v2".into();
    draft2.observed_at = Some(ts2);
    draft2.source_revision = Some(2);
    let entry2 = match plan_long_term_memory_upsert(None, &draft2, ts2, None) {
        LongTermMemoryEntryPlan::Created(e) => e,
        other => panic!("expected Created, got {other:?}"),
    };
    let mat2 = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry2,
        ts2,
        None,
        vec![],
    )
    .unwrap();
    assert_eq!(mat1.owner_ref, mat2.owner_ref);
    assert_ne!(mat1.content_digest, mat2.content_digest);
    let head2 = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: mat2.owner_ref.clone(),
        current_revision: mat2.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: mat2.owner_revision,
            content_digest: mat2.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 2,
    };
    let seed_ltm = |p: &ScopedStoragePlatform,
                    head: &LongTermMemoryHeadManifest,
                    mats: &[&LongTermMemoryVersionMaterial],
                    entry: &bm_core::memory::LongTermMemoryEntry,
                    rev: u64| {
        let hk = long_term_version_head_key(space, space, &head.owner_ref).unwrap();
        let mat_vals: Vec<LongTermMemoryVersionMaterial> =
            mats.iter().map(|m| (*m).clone()).collect();
        let scope_m = LongTermMemoryVersionScopeManifest::build(
            space,
            space,
            rev,
            std::slice::from_ref(head),
            &mat_vals,
            &[],
            &[],
            8,
            &[],
        )
        .unwrap();
        let facet =
            build_long_term_memory_facet_index_doc(entry, space, vec![space.into()], rev).unwrap();
        let fk = scoped_memory_facet_owner_storage_key(space, space, &facet.owner_ref).unwrap();
        let fmk = memory_facet_manifest_key(space, space).unwrap();
        let fm = MemoryFacetIndexManifest {
            schema_version: 1,
            memory_space_id: space.into(),
            subject_id: space.into(),
            owner_doc_count: 1,
            posting_doc_count: 0,
            revision: rev,
            owner_versions: vec![MemoryFacetOwnerVersion {
                owner_ref: facet.owner_ref.clone(),
                owner_revision: facet.owner_revision,
                facet_index_revision: facet.facet_index_revision,
            }],
            posting_revisions: vec![],
        };
        let mut batch = WriteBatch::new("seed-ltm")
            .with_mutation(Mutation::PutJson {
                namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_m.physical_key.clone(),
                value: serde_json::to_value(&scope_m).unwrap(),
            })
            .with_mutation(Mutation::PutJson {
                namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                key: hk,
                value: serde_json::to_value(head).unwrap(),
            })
            .with_mutation(Mutation::PutJson {
                namespace: MEMORY_FACET_INDEX_NAMESPACE.into(),
                key: fk,
                value: serde_json::to_value(&facet).unwrap(),
            })
            .with_mutation(Mutation::PutJson {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.into(),
                key: fmk,
                value: serde_json::to_value(&fm).unwrap(),
            });
        for m in mats {
            let mk = long_term_version_material_key(space, space, &m.owner_ref, m.owner_revision)
                .unwrap();
            batch.mutations.push(Mutation::PutJson {
                namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                key: mk,
                value: serde_json::to_value(m).unwrap(),
            });
        }
        p.storage().commit(batch).unwrap();
        let deps = p
            .storage()
            .with_snapshot(|s| {
                super::target_reconcile::plan_restore_source_dependents_in_snapshot(
                    s,
                    &subj_scope(space, subject),
                    "seed-ltm-deps",
                )
            })
            .unwrap();
        let mut db = WriteBatch::new("seed-ltm-deps");
        for (ns, key, value) in deps {
            db.mutations.push(Mutation::PutJson {
                namespace: ns,
                key,
                value,
            });
        }
        p.storage().commit(db).unwrap();
    };
    let dst = open_sql(&dir.join("dst-h1.db"), SqliteJournalMode::Wal);
    seed_ltm(&dst, &head1, &[&mat1], &entry1, 1);
    let src = open_sql(&dir.join("src-h1.db"), SqliteJournalMode::Wal);
    seed_ltm(&src, &head2, &[&mat2], &entry2, 2);
    let arc = dir.join("h1.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    // Without H1's fix, stream_import fell back to stale live LT_MATERIAL and silently succeeded.
    // With H1 fixed, staged LT_MATERIAL is seen and same-revision digest conflict fails closed.
    let err = import_memory_space_stream(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("source dependent root is not canonical"),
        "expected same-revision digest conflict, got: {err}"
    );
    let root_key =
        bm_core::memory::ProceduralSourceDependentsRootV1::key(space, &mat2.owner_ref).unwrap();
    let root: bm_core::memory::ProceduralSourceDependentsRootV1 = serde_json::from_value(
        dst.storage()
            .get_json(PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, &root_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        root.current,
        bm_core::memory::ProceduralSourcePostImageV1::Present { ref content_digest, .. }
            if *content_digest == format!("sha256:{}", mat1.content_digest)
    ));

    // H2: refresh_rebound_turn_recall_refs preserves unrelated aux manifests & non-turn bindings.
    let mut snap = empty_v37_snapshot();
    let attr_addr = RecallIndexAddress::json(
        "conversation_transcript_attr",
        "attr-1",
        1,
        1_000,
        &json!({"k": "v"}),
    )
    .unwrap();
    let aux = ConversationTranscriptAuxManifest::build(
        1,
        space,
        subject,
        "cli",
        "chat-1",
        "turn-1",
        vec![attr_addr],
    )
    .unwrap();
    snap.json
        .entry(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE.into())
        .or_default()
        .insert(
            aux.physical_key.clone(),
            serde_json::to_value(&aux).unwrap(),
        );
    let turn_key = "turn-k1".to_string();
    let turn_bkey =
        recall_owner_scope_binding_key("json", CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap();
    let old_turn_b = RecallOwnerScopeBinding::build(
        space,
        subject,
        "json",
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &turn_key,
        &format!("sha256:{}", "a".repeat(64)),
    )
    .unwrap();
    let ltm_bkey =
        recall_owner_scope_binding_key("json", LONG_TERM_VERSION_MATERIAL_NAMESPACE, "ltm-k1")
            .unwrap();
    let ltm_b = RecallOwnerScopeBinding::build(
        space,
        space,
        "json",
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        "ltm-k1",
        &format!("sha256:{}", "b".repeat(64)),
    )
    .unwrap();
    let bmap = snap
        .json
        .entry(RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into())
        .or_default();
    bmap.insert(
        turn_bkey.clone(),
        serde_json::to_value(&old_turn_b).unwrap(),
    );
    bmap.insert(ltm_bkey, serde_json::to_value(&ltm_b).unwrap());
    let new_turn_val = json!({"rebound": true});
    let mut rebound = std::collections::BTreeMap::new();
    rebound.insert(turn_key.clone(), new_turn_val.clone());
    let mut out = Vec::new();
    super::target_reconcile::refresh_rebound_turn_recall_refs(
        "test",
        &super::snapshot_verify::SnapshotRefView::new(&snap),
        &rebound,
        &mut out,
    )
    .unwrap();
    assert_eq!(out.len(), 1);
    let expected_sha = format!(
        "sha256:{:x}",
        Sha256::digest(bm_core::compact_runtime::json::to_vec(&new_turn_val).unwrap())
    );
    match &out[0] {
        Mutation::PutJson {
            namespace,
            key,
            value,
        } => {
            assert_eq!(namespace, RECALL_OWNER_SCOPE_BINDING_NAMESPACE);
            assert_eq!(key, &turn_bkey);
            let updated: RecallOwnerScopeBinding = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(updated.owner_content_sha256, expected_sha);
        }
        other => panic!("expected PutJson, got {other:?}"),
    }

    // H3 + M1: ActiveTaskRunByChatIndex scope + subject-prefix dependency filter + strict control checks.
    let key_a = scoped_task_run_key(space, subject, "r1");
    let key_b = scoped_task_run_key(space, other_subject, "r2");
    let addr_a =
        RecallIndexAddress::json("task_run", &key_a, 1, 1_000, &json!({"id": "a"})).unwrap();
    let addr_b =
        RecallIndexAddress::json("task_run", &key_b, 1, 1_000, &json!({"id": "b"})).unwrap();
    let chat_idx =
        ActiveTaskRunByChatIndex::build(1, space, "cli", "chat-1", vec![addr_a, addr_b]).unwrap();
    let chat_val = serde_json::to_value(&chat_idx).unwrap();
    assert!(super::scope_ownership::json_document_belongs_to_scope(
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        &chat_idx.physical_key,
        &chat_val,
        &subj_scope(space, subject),
    ));
    assert!(!super::scope_ownership::json_document_belongs_to_scope(
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        &chat_idx.physical_key,
        &chat_val,
        &subj_scope("space:other", subject),
    ));
    let mut expanded = std::collections::BTreeSet::new();
    super::scope_ownership::expand_one_doc_dependencies(
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        &chat_idx.physical_key,
        &chat_val,
        &subj_scope(space, subject),
        1024,
        &mut expanded,
    )
    .unwrap();
    assert!(expanded.contains(&("task_run".to_string(), key_a)));
    assert!(!expanded.contains(&("task_run".to_string(), key_b)));
    assert!(!super::scope_ownership::json_document_belongs_to_scope(
        bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE,
        "rev-key",
        &json!({"factual_owner_id": space}),
        &subj_scope(space, subject),
    ));
    assert!(!super::scope_ownership::json_document_belongs_to_scope(
        bm_core::memory::LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        "tomb-key",
        &json!({"factual_owner_id": space}),
        &subj_scope(space, subject),
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn exclude_private_rebuild_strips_predecessor_whose_purged_successor_had_private_tombstone() {
    use bm_core::memory::{
        bind_long_term_version_creation, bind_long_term_version_mutation,
        long_term_version_scope_manifest_key, scoped_long_term_control_storage_key,
        LongTermControlOperation, LongTermMemoryControlRevisionIntent,
        LongTermMemoryVersionCreateIntent, LongTermMemoryVersionMutationIntent,
        LongTermMemoryVersionTransitionBinding, LongTermVersionOwnerSnapshot,
        LongTermVersionRetentionLease, VerifiedPurgedCrossOwnerSuccessor,
        LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    };

    let space = "space:priv-tomb-rebuild";
    let now = 1_800_000_000u64;
    let lease = LongTermVersionRetentionLease::try_new(8).unwrap();

    let draft_a = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "topic_shared_predecessor".into(),
        content: "Shared predecessor A whose successor later became private.".into(),
        keywords: vec!["shared".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: None,
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: None,
        observed_at: Some(now),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let LongTermMemoryEntryPlan::Created(entry_a) =
        plan_long_term_memory_upsert(None, &draft_a, now, Some(1))
    else {
        panic!("expected Created(A)");
    };
    let created_a = bind_long_term_version_creation(
        LongTermMemoryVersionCreateIntent {
            memory_space_id: space.into(),
            factual_owner_id: space.into(),
            projection: entry_a.clone(),
            governed_evidence_refs: Vec::new(),
            requested_at: now,
        },
        lease,
    )
    .unwrap();

    let draft_b = LongTermMemoryDraft {
        topic: "topic_private_successor".into(),
        content: "Successor B promoted to PrivateGarden before purge.".into(),
        privacy: MemoryPrivacyClass::PrivateGarden,
        observed_at: Some(now + 10),
        ..draft_a
    };
    let LongTermMemoryEntryPlan::Created(entry_b) =
        plan_long_term_memory_upsert(None, &draft_b, now + 10, Some(2))
    else {
        panic!("expected Created(B)");
    };
    let sup_intent = LongTermMemoryControlRevisionIntent::for_owner_change(
        "rev-sup-a-b",
        LongTermControlOperation::Supersede,
        &entry_a,
        Some(&entry_b),
        "supersede to private B",
        space.into(),
        Some("agent:a".into()),
        space,
        now + 10,
        Vec::new(),
    )
    .unwrap();
    let superseded = bind_long_term_version_mutation(
        LongTermMemoryVersionMutationIntent {
            control_revision_intent: sup_intent,
            successor_projection: Some(entry_b.clone()),
            human_confirmation_authority: None,
            audit_transaction_id: "tx-sup".into(),
        },
        &LongTermVersionOwnerSnapshot {
            head: created_a.head.clone(),
            retained_materials: vec![created_a.material.clone()],
            transitions: Vec::new(),
            prior_control_revision_ids: Vec::new(),
        },
        lease,
    )
    .unwrap();
    let mut head_a_term = created_a.head.clone();
    head_a_term.terminal_transition_ref = Some(created_a.material.owner_revision_ref());
    head_a_term.manifest_revision = 2;
    let mat_b = superseded.successor_material.clone().unwrap();
    let head_b = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: mat_b.owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: mat_b.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };

    let del_intent = LongTermMemoryControlRevisionIntent::for_owner_change(
        "rev-del-b",
        LongTermControlOperation::Delete,
        &entry_b,
        None,
        "delete private successor B",
        space.into(),
        Some("agent:a".into()),
        space,
        now + 20,
        Vec::new(),
    )
    .unwrap();
    let deleted_b = bind_long_term_version_mutation(
        LongTermMemoryVersionMutationIntent {
            control_revision_intent: del_intent,
            successor_projection: None,
            human_confirmation_authority: None,
            audit_transaction_id: "tx-del".into(),
        },
        &LongTermVersionOwnerSnapshot {
            head: head_b,
            retained_materials: vec![mat_b],
            transitions: Vec::new(),
            prior_control_revision_ids: Vec::new(),
        },
        lease,
    )
    .unwrap();
    let tomb_b = deleted_b.tombstone.clone().unwrap();
    assert_eq!(tomb_b.privacy_class, MemoryPrivacyClass::PrivateGarden);

    let proof = VerifiedPurgedCrossOwnerSuccessor::verify(
        &superseded.control_revision,
        &created_a.material,
        &tomb_b,
        std::slice::from_ref(&deleted_b.control_revision),
    )
    .unwrap();
    let sup_rev_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &superseded.control_revision.revision_id,
    )
    .unwrap();
    let del_rev_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &deleted_b.control_revision.revision_id,
    )
    .unwrap();
    let tb_a = LongTermMemoryVersionTransitionBinding::new(
        superseded.control_revision.transition.predecessor.clone(),
        sup_rev_key.clone(),
        superseded.control_revision.content_digest.clone(),
    )
    .unwrap();
    let scope_manifest = LongTermMemoryVersionScopeManifest::build(
        space,
        space,
        1,
        std::slice::from_ref(&head_a_term),
        std::slice::from_ref(&created_a.material),
        std::slice::from_ref(&superseded.control_revision.transition),
        std::slice::from_ref(&tb_a),
        8,
        std::slice::from_ref(&proof),
    )
    .unwrap();

    let mut snap = crate::StoreSnapshot::default();
    let put = |snap: &mut crate::StoreSnapshot, ns: &str, k: String, v: Value| {
        snap.json.entry(ns.to_string()).or_default().insert(k, v);
    };
    put(
        &mut snap,
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        long_term_version_scope_manifest_key(space, space).unwrap(),
        serde_json::to_value(&scope_manifest).unwrap(),
    );
    put(
        &mut snap,
        LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        long_term_version_head_key(space, space, &head_a_term.owner_ref).unwrap(),
        serde_json::to_value(&head_a_term).unwrap(),
    );
    put(
        &mut snap,
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        long_term_version_material_key(space, space, &created_a.material.owner_ref, 1).unwrap(),
        serde_json::to_value(&created_a.material).unwrap(),
    );
    put(
        &mut snap,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        sup_rev_key,
        serde_json::to_value(&superseded.control_revision).unwrap(),
    );
    put(
        &mut snap,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        del_rev_key,
        serde_json::to_value(&deleted_b.control_revision).unwrap(),
    );
    put(
        &mut snap,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        scoped_long_term_control_storage_key(
            space,
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            &tomb_b.record_id,
        )
        .unwrap(),
        serde_json::to_value(&tomb_b).unwrap(),
    );

    let removed = super::closure_rebuild::rebuild_projected_long_term_private_closure(
        &mut snap, space, 64, 8,
    )
    .expect("ExcludePrivate rebuild must succeed");
    assert!(!removed.is_empty());
    assert!(
        !snap
            .json
            .values()
            .flat_map(|docs| docs.values())
            .any(|v| v.to_string().contains("topic_shared_predecessor")),
        "ExcludePrivate rebuild must strip predecessor A whose purged successor B had PrivateGarden tombstone"
    );
    assert!(snap
        .json
        .get(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)
        .is_none());
}

#[test]
fn exclude_private_import_and_swap_reject_private_and_perception_tombstones() {
    use bm_core::memory::{
        scoped_long_term_control_storage_key, LongTermControlOperation, LongTermMemoryTombstone,
        LongTermTombstoneScope, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
    };

    let space = "space:tomb-policy-guard";
    let make_tomb =
        |id: &str, privacy: MemoryPrivacyClass, has_perception: bool| LongTermMemoryTombstone {
            schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
            tombstone_id: format!("tomb-{id}"),
            memory_space_id: space.into(),
            record_id: id.into(),
            operation: LongTermControlOperation::Delete,
            last_owner_revision: 1,
            last_source_revision: Some(1),
            previous_digest: format!("sha256:{}", "a".repeat(64)),
            source_scope: LongTermTombstoneScope::World,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            privacy_class: privacy,
            has_perception_sources: has_perception,
            purged_control_revision_ids: vec![format!("rev-del-{id}")],
            reason: "test_purge".into(),
            factual_owner_id: space.into(),
            actor_subject_id: Some("agent:a".into()),
            created_at: 1_800_000_020,
        };

    let pub_val =
        serde_json::to_value(make_tomb("pub", MemoryPrivacyClass::PublicRuntime, false)).unwrap();
    let shared_val = serde_json::to_value(make_tomb(
        "shared",
        MemoryPrivacyClass::SharedWithSubject,
        false,
    ))
    .unwrap();
    let priv_val =
        serde_json::to_value(make_tomb("priv", MemoryPrivacyClass::PrivateGarden, false)).unwrap();
    let soul_val =
        serde_json::to_value(make_tomb("soul", MemoryPrivacyClass::SoulPrivate, false)).unwrap();
    let diag_val = serde_json::to_value(make_tomb(
        "diag",
        MemoryPrivacyClass::OperatorDiagnostic,
        false,
    ))
    .unwrap();
    let perc_val = serde_json::to_value(make_tomb(
        "perc",
        MemoryPrivacyClass::SharedWithSubject,
        true,
    ))
    .unwrap();
    let corrupt_val = json!({"broken": true});

    // Public and SharedWithSubject (without perception sources) are allowed in ExcludePrivate.
    for ok_val in [&pub_val, &shared_val] {
        assert!(!super::disclosure::snapshot_doc_requires_private_export(
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            ok_val,
        ));
        assert!(per_document_json_included_in_archive(
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            ok_val,
            false,
        )
        .unwrap());
    }

    // Private classes, perception-sourced tombstones, and corrupt JSON fail closed.
    for bad_val in [&priv_val, &soul_val, &diag_val, &perc_val] {
        assert!(super::disclosure::snapshot_doc_requires_private_export(
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            bad_val,
        ));
        assert!(!per_document_json_included_in_archive(
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            bad_val,
            false,
        )
        .unwrap());
        let mut smuggled = crate::StoreSnapshot::default();
        smuggled
            .json
            .entry(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.into())
            .or_default()
            .insert(
                scoped_long_term_control_storage_key(
                    space,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    "smuggled",
                )
                .unwrap(),
                bad_val.clone(),
            );
        let err = super::disclosure::ensure_archive_policy_boundary(
            &smuggled,
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        )
        .expect_err("ExcludePrivate boundary must reject private or perception tombstone");
        assert!(
            err.to_string()
                .contains("public_archive_contains_private_document"),
            "unexpected error: {err}"
        );
    }
    assert!(super::disclosure::snapshot_doc_requires_private_export(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &corrupt_val,
    ));
    assert!(per_document_json_included_in_archive(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &corrupt_val,
        false,
    )
    .is_err());

    // Direct SQLite archive_swap guard MUST reject smuggling a private or perception tombstone.
    let dir = temp_dir("tomb-swap-guard");
    let dst = open_sql(&dir.join("dst.db"), SqliteJournalMode::Wal);
    let gen = dst.storage().with_snapshot(|s| s.generation()).unwrap();
    for (label, bad_val) in [("priv", &priv_val), ("perc", &perc_val)] {
        let evil_path = dir.join(format!("evil-{label}.db"));
        let evil = open_sql(&evil_path, SqliteJournalMode::DeleteStrict);
        evil.storage()
            .commit(
                WriteBatch::new("evil-tomb").with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.into(),
                    key: format!("tomb-key-{label}"),
                    value: bad_val.clone(),
                }),
            )
            .unwrap();
        drop(evil);
        let err = dst
            .storage()
            .replace_exact_scope_from_staged_sqlite(
                &evil_path,
                &ExactScopeSwapSpec {
                    include_private: false,
                    expected_generation: gen,
                    expected_subject_authority: None,
                    delete_json: &[],
                    delete_blobs: &[],
                    delete_event_ids: &[],
                    extra_derived_json: &[],
                },
            )
            .expect_err("archive_swap must reject private/perception tombstone in ExcludePrivate");
        assert!(
            err.to_string().contains("cannot be imported"),
            "unexpected swap error for {label}: {err}"
        );
    }
    drop(dst);
    let _ = fs::remove_dir_all(&dir);
}
