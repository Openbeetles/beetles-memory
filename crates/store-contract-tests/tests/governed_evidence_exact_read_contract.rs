#![cfg(all(feature = "embedded-store", feature = "sqlite-store"))]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    governed_evidence_source_ref_from_document, plan_governed_evidence_document_upsert,
    GovernedEvidenceDocument, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentPlan, GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority,
    MemoryPrivacyClass,
};
use bm_sdk::nonproduction_replay_harness::{
    GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest, StoreBackendConfig,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
};
use bm_sdk::{
    MemoryCapabilityPolicy, MemoryClock, MemoryEvidenceDocumentMutation,
    MemoryEvidenceDocumentReadRequest, MemoryIdentity, MemoryPrivacyPolicy, MemoryRuntime,
    MemoryScope, MemoryStoreHandle, MemoryWriteRequest, NoopMemoryAuditSink,
};
use serde_json::{json, Value};

const MEMORY_SPACE_ID: &str = "space:owner-default";
const MOUNTED_SUBJECT_ID: &str = "agent:agent-main";
const OWNER_NAMESPACE: &str = "governed_evidence_documents";
const CLAIM_NAMESPACE: &str = "governed_evidence_source_refs";

struct FixedClock;

impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        1_800_000_000
    }
}

struct RuntimeCase {
    name: &'static str,
    store: MemoryStoreHandle,
    cleanup_root: Option<PathBuf>,
}

#[derive(Clone)]
struct GovernedFixture {
    manifest: GovernedEvidenceSourceClaimManifest,
    owners: Vec<GovernedEvidenceDocument>,
}

fn temp_root(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "bm-governed-evidence-exact-read-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn draft(document_id: &str, source_revision: u64) -> GovernedEvidenceDocumentDraft {
    let source_locator = format!("opaque://exact-read/{document_id}");
    let canonical_evidence_group =
        canonical_recall_evidence_group(&format!("exact_read:{document_id}"));
    let body = format!("Exact governed evidence body for {document_id}.");
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:exact-read".to_string(),
        ordinal: 0,
        body: body.clone(),
    }];
    GovernedEvidenceDocumentDraft {
        memory_space_id: MEMORY_SPACE_ID.to_string(),
        mounted_subject_id: MOUNTED_SUBJECT_ID.to_string(),
        document_id: document_id.to_string(),
        scope: Default::default(),
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: source_locator.clone(),
        canonical_evidence_group: canonical_evidence_group.clone(),
        evidence_family_group: None,
        source_revision,
        body: body.clone(),
        chunks: chunks.clone(),
        content_digest: governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            &body,
            &chunks,
        ),
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: 1_799_999_900 + source_revision,
    }
}

fn governed_fixture() -> GovernedFixture {
    let owners = [("evidence:exact-read:a", 1), ("evidence:exact-read:b", 2)]
        .into_iter()
        .map(|(document_id, revision)| {
            match plan_governed_evidence_document_upsert(
                None,
                &draft(document_id, revision),
                1_800_000_000,
                1,
            ) {
                GovernedEvidenceDocumentPlan::Created(owner) => owner,
                other => panic!("fixture owner must be created: {other:?}"),
            }
        })
        .collect::<Vec<_>>();
    let claims = owners
        .iter()
        .map(|owner| governed_evidence_source_ref_from_document(owner).expect("source claim"))
        .collect::<Vec<_>>();
    let bindings = owners
        .iter()
        .zip(&claims)
        .map(|(owner, claim)| {
            GovernedEvidenceOwnerClaimBinding::from_document_claim(owner, claim)
                .expect("owner claim binding")
        })
        .collect::<Vec<_>>();
    let manifest = GovernedEvidenceSourceClaimManifest::build(
        MEMORY_SPACE_ID,
        MOUNTED_SUBJECT_ID,
        bindings,
        16,
    )
    .expect("governed manifest");
    GovernedFixture { manifest, owners }
}

fn runtime_cases() -> Vec<RuntimeCase> {
    let sqlite_root = temp_root("sqlite-runtime");
    std::fs::create_dir_all(&sqlite_root).expect("sqlite runtime root");
    let native = ProfileId::native_dev_full().expect("native dev-full profile");
    let configs = [
        (
            "in-memory",
            StoreBackendConfig::in_memory(native).expect("in-memory config"),
            None,
        ),
        (
            "embedded",
            StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).expect("embedded config"),
            None,
        ),
        (
            "sqlite",
            StoreBackendConfig::sqlite(sqlite_root.join("memory.sqlite3"), native)
                .expect("sqlite config"),
            Some(sqlite_root),
        ),
    ];
    configs
        .into_iter()
        .map(|(name, config, cleanup_root)| RuntimeCase {
            name,
            store: MemoryStoreHandle::open_for_nonproduction_harness(config)
                .unwrap_or_else(|error| panic!("open {name} runtime store: {error}")),
            cleanup_root,
        })
        .collect()
}

fn runtime(store: MemoryStoreHandle, case_name: &str) -> MemoryRuntime {
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").expect("identity"))
        .scope(MemoryScope::new("test", format!("exact-read-{case_name}")).expect("scope"))
        .store(store)
        .clock(Arc::new(FixedClock))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap_or_else(|error| panic!("build {case_name} runtime: {error}"))
}

#[test]
fn supported_backends_return_the_same_exact_governed_evidence_view() {
    let fixture = governed_fixture();
    let expected_ids = fixture
        .owners
        .iter()
        .take(1)
        .map(|owner| owner.document_id.clone())
        .collect::<Vec<_>>();

    for case in runtime_cases() {
        let case_name = case.name;
        let runtime = runtime(case.store.clone(), case_name);
        for (index, document_id) in expected_ids.iter().enumerate() {
            runtime
                .write(MemoryWriteRequest::GovernedEvidenceDocuments {
                    mutations: vec![MemoryEvidenceDocumentMutation::Upsert {
                        draft: Box::new(draft(document_id, index as u64 + 1)),
                    }],
                })
                .unwrap_or_else(|error| panic!("write governed evidence on {case_name}: {error}"));
        }

        let report = runtime
            .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
                memory_space_id: MEMORY_SPACE_ID.to_string(),
                document_ids: expected_ids.clone(),
            })
            .unwrap_or_else(|error| panic!("exact governed read on {case_name}: {error}"));

        assert!(report.store_snapshot_consistent, "{case_name}");
        assert_eq!(
            report
                .documents
                .iter()
                .map(|document| document.owner_ref.owner_id.clone())
                .collect::<Vec<_>>(),
            expected_ids,
            "{case_name}"
        );
        assert!(report.missing_document_ids.is_empty(), "{case_name}");
        let missing = runtime
            .read_governed_evidence_documents(MemoryEvidenceDocumentReadRequest {
                memory_space_id: MEMORY_SPACE_ID.to_string(),
                document_ids: vec!["evidence:exact-read:missing".to_string()],
            })
            .unwrap_or_else(|error| panic!("exact missing read on {case_name}: {error}"));
        assert!(missing.store_snapshot_consistent, "{case_name}");
        assert!(missing.documents.is_empty(), "{case_name}");
        assert_eq!(
            missing.missing_document_ids,
            vec!["evidence:exact-read:missing".to_string()],
            "{case_name} must return explicit absence"
        );

        let snapshot = case
            .store
            .replay_harness()
            .export_store_snapshot()
            .unwrap_or_else(|error| panic!("export {case_name} snapshot: {error}"));
        let manifest_val = snapshot
            .json
            .get(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE)
            .and_then(|docs| docs.values().next())
            .unwrap_or_else(|| panic!("{case_name} manifest"));
        let manifest: GovernedEvidenceSourceClaimManifest =
            serde_json::from_value(manifest_val.clone()).expect("typed manifest");
        let actual_owner_keys = snapshot
            .json
            .get(OWNER_NAMESPACE)
            .map(|docs| {
                docs.keys()
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default();
        let actual_claim_keys = snapshot
            .json
            .get(CLAIM_NAMESPACE)
            .map(|docs| {
                docs.keys()
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default();
        assert_eq!(
            manifest
                .owner_keys
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            actual_owner_keys,
            "{case_name} owners must come from the same manifest closure"
        );
        assert_eq!(
            manifest
                .claim_keys
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            actual_claim_keys,
            "{case_name} claims must be manifest-derived"
        );
        let cleanup_root = case.cleanup_root.clone();
        drop(runtime);
        drop(case);
        if let Some(root) = cleanup_root {
            std::fs::remove_dir_all(root).expect("remove runtime backend root");
        }
    }
}

#[test]
fn legacy_v1_and_unknown_manifest_shapes_fail_closed() {
    let fixture = governed_fixture();
    let bindings = fixture.manifest.owner_claim_bindings.clone();

    let mut legacy_v1 = serde_json::to_value(&fixture.manifest).expect("manifest JSON");
    legacy_v1["schema_version"] = json!(1);
    let legacy_v1: GovernedEvidenceSourceClaimManifest =
        serde_json::from_value(legacy_v1).expect("legacy version still has a typed shape");
    assert!(legacy_v1
        .validate_exact(MEMORY_SPACE_ID, MOUNTED_SUBJECT_ID, bindings.clone(), 16)
        .is_err());

    let mut unknown = serde_json::to_value(&fixture.manifest).expect("manifest JSON");
    unknown["unknown_owner_projection"] = Value::Bool(true);
    assert!(serde_json::from_value::<GovernedEvidenceSourceClaimManifest>(unknown).is_err());
}

#[test]
fn owner_claim_manifest_rejects_instance_substitution_at_a_stable_address() {
    let mut shared_draft = draft("evidence:exact-read:a", 1);
    shared_draft.scope = bm_core::memory::EvidenceDocumentScope::SpaceShared;
    shared_draft.privacy = MemoryPrivacyClass::PublicRuntime;
    let initial_owner =
        match plan_governed_evidence_document_upsert(None, &shared_draft, 1_800_000_000, 1) {
            GovernedEvidenceDocumentPlan::Created(owner) => owner,
            other => panic!("shared fixture owner must be created: {other:?}"),
        };
    let initial_claim =
        governed_evidence_source_ref_from_document(&initial_owner).expect("initial claim");
    let initial_binding =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&initial_owner, &initial_claim)
            .expect("initial binding");
    let manifest = GovernedEvidenceSourceClaimManifest::build(
        MEMORY_SPACE_ID,
        MOUNTED_SUBJECT_ID,
        vec![initial_binding],
        16,
    )
    .expect("shared manifest");

    let mut owner = initial_owner;
    owner.owner_incarnation += 1;
    assert!(
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &initial_claim).is_err()
    );

    let replacement = governed_evidence_source_ref_from_document(&owner).unwrap();
    assert_eq!(replacement.physical_key, initial_claim.physical_key);
    let next =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &replacement).unwrap();
    let mut bindings = manifest.owner_claim_bindings.clone();
    let slot = bindings
        .iter_mut()
        .find(|entry| entry.owner_physical_key == owner.physical_key)
        .unwrap();
    assert_ne!(slot.binding_digest, next.binding_digest);
    *slot = next;
    assert!(manifest
        .validate_exact(MEMORY_SPACE_ID, MOUNTED_SUBJECT_ID, bindings, 16)
        .is_err());
}
