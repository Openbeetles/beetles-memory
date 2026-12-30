//! Typed JSON admission and semantic `StoreSnapshot` import validation at the
//! `ScopedStoragePlatform` boundary (zero legacy store imports).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    governed_evidence_source_ref_from_document, memory_facet_manifest_key,
    scoped_memory_facet_owner_storage_key, validate_governed_evidence_document,
    validate_governed_evidence_source_ref, validate_memory_facet_manifest, ConversationMeta,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane,
    MemoryFacetIndexDoc, MemoryFacetIndexManifest, MemoryFacetOwnerVersion, MemoryFacetPostingDoc,
    MemoryFacetStatus, PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceJob, MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::RuntimeSkillOwnerRecord;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    decode_typed_recall_index, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, TypedRecallIndex,
};
use crate::runtime::recall_store::manifests::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{
    lookup_blob_namespace, lookup_json_namespace, CONVERSATION_META_NAMESPACE,
    SUBJECT_AUTHORITY_NAMESPACE,
};
use crate::storage::types::StoreSnapshot;

pub(crate) fn admit_store_json_document(
    namespace: &str,
    key: &str,
    value: &Value,
    stage: &'static str,
) -> Result<()> {
    if lookup_json_namespace(namespace).is_none() {
        return Err(Error::config(
            stage,
            format!("unknown or forbidden legacy json namespace: {namespace}"),
        ));
    }
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err(Error::config(stage, "invalid json store key"));
    }
    match namespace {
        SUBJECT_AUTHORITY_NAMESPACE => {
            crate::runtime::subject_authority_store::validate_subject_authority_entry(key, value)
                .map_err(|err| Error::config(stage, err.to_string()))?;
        }
        RUNTIME_SKILL_RECORD_NAMESPACE => {
            let rec: RuntimeSkillOwnerRecord =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    Error::config(stage, format!("invalid runtime skill owner: {e}"))
                })?;
            if rec.physical_key != key {
                return Err(Error::config(
                    stage,
                    "runtime skill physical key differs from storage key",
                ));
            }
            let report = rec.validate_contract();
            if !report.accepted {
                return Err(Error::config(stage, format!("{:?}", report.failures)));
            }
        }
        POST_TURN_GOVERNANCE_JOB_NAMESPACE => {
            let job: PostTurnGovernanceJob = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(stage, format!("invalid governance job: {e}")))?;
            if job.job_id != key {
                return Err(Error::config(
                    stage,
                    "governance job key differs from canonical job_id",
                ));
            }
            job.validate()
                .map_err(|e| Error::config(stage, e.to_string()))?;
        }
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE => {
            let binding: PostTurnGovernanceBindingSnapshotV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(stage, format!("invalid binding snapshot: {e}")))?;
            if format!("{}:{}", binding.binding_id, binding.binding_revision) != key {
                return Err(Error::config(
                    stage,
                    "governance binding snapshot key differs from canonical binding address",
                ));
            }
            binding
                .validate()
                .map_err(|e| Error::config(stage, e.to_string()))?;
        }
        CONVERSATION_META_NAMESPACE => {
            let meta: ConversationMeta = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(stage, format!("invalid conversation meta: {e}")))?;
            meta.validate()
                .map_err(|e| Error::config(stage, e.to_string()))?;
            if ConversationMeta::storage_key_for(&meta.key, &meta.mounted_subject_id) != key {
                return Err(Error::config(
                    stage,
                    "conversation meta key differs from canonical storage key",
                ));
            }
        }
        ConversationRecallManifest::NAMESPACE => {
            decode_typed_recall_index::<ConversationRecallManifest>(key, value.clone())
                .map_err(|e| Error::config(stage, e.to_string()))?;
        }
        ConversationTranscriptPageIndex::NAMESPACE => {
            decode_typed_recall_index::<ConversationTranscriptPageIndex>(key, value.clone())
                .map_err(|e| Error::config(stage, e.to_string()))?;
        }
        ConversationTranscriptAuxManifest::NAMESPACE => {
            decode_typed_recall_index::<ConversationTranscriptAuxManifest>(key, value.clone())
                .map_err(|e| Error::config(stage, e.to_string()))?;
        }
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            let doc: GovernedEvidenceDocument =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(stage, format!("invalid evidence doc: {e}")))?;
            validate_governed_evidence_document(&doc)
                .map_err(|e| Error::config(stage, format!("{e:?}")))?;
            if doc.physical_key != key {
                return Err(Error::config(
                    stage,
                    "evidence document key differs from physical_key",
                ));
            }
        }
        GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE => {
            let claim: GovernedEvidenceSourceRef =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    Error::config(stage, format!("invalid evidence source ref: {e}"))
                })?;
            if claim.physical_key != key {
                return Err(Error::config(
                    stage,
                    "evidence source ref key differs from physical_key",
                ));
            }
        }
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE => {
            let manifest: GovernedEvidenceSourceClaimManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(stage, format!("invalid evidence manifest: {e}")))?;
            if manifest.physical_key != key {
                return Err(Error::config(
                    stage,
                    "evidence claim manifest key differs from physical_key",
                ));
            }
        }
        MEMORY_FACET_INDEX_NAMESPACE => {
            let doc: MemoryFacetIndexDoc = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(stage, format!("invalid facet index doc: {e}")))?;
            let owner_scope = match doc.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => doc.memory_space_id.as_str(),
                GovernedMemoryOwnerPlane::EvidenceDocument => doc
                    .subject_ids
                    .first()
                    .map(String::as_str)
                    .unwrap_or(doc.memory_space_id.as_str()),
                _ => doc.memory_space_id.as_str(),
            };
            let expected = scoped_memory_facet_owner_storage_key(
                &doc.memory_space_id,
                owner_scope,
                &doc.owner_ref,
            )
            .map_err(|e| Error::config(stage, e.to_string()))?;
            if expected != key {
                return Err(Error::config(
                    stage,
                    "facet index key differs from canonical storage key",
                ));
            }
        }
        MEMORY_FACET_POSTING_NAMESPACE => {
            if value.get("posting_revisions").is_some() {
                let manifest: MemoryFacetIndexManifest =
                    bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                        Error::config(stage, format!("invalid facet manifest: {e}"))
                    })?;
                let expected =
                    memory_facet_manifest_key(&manifest.memory_space_id, &manifest.subject_id)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                if expected != key {
                    return Err(Error::config(
                        stage,
                        "facet manifest key differs from canonical storage key",
                    ));
                }
                validate_memory_facet_manifest(
                    &manifest.memory_space_id,
                    &manifest.subject_id,
                    &manifest,
                )
                .map_err(|e| Error::config(stage, e.to_string()))?;
            } else {
                let posting: MemoryFacetPostingDoc =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|e| Error::config(stage, format!("invalid facet posting: {e}")))?;
                if posting.posting_key != key {
                    return Err(Error::config(
                        stage,
                        "facet posting key differs from posting_key",
                    ));
                }
            }
        }
        _ => {
            if super::soul_snapshot_closure::admit_protected_soul_or_relationship_json(
                namespace, key, value, stage,
            )? {
                return Ok(());
            }
            if !value.is_object() {
                return Err(Error::config(
                    stage,
                    format!("json document in {namespace}/{key} must be a JSON object"),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_blob_admission_key(
    namespace: &str,
    key: &str,
    stage: &'static str,
) -> Result<()> {
    if lookup_blob_namespace(namespace).is_none() {
        return Err(Error::config(
            stage,
            format!("unknown or forbidden blob namespace: {namespace}"),
        ));
    }
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err(Error::config(stage, "invalid blob store key"));
    }
    if namespace == "skills" && key.starts_with("agent_tool_experience") {
        return Err(Error::config(
            stage,
            "legacy unscoped Agent Tool experience blob in skills namespace is forbidden",
        ));
    }
    Ok(())
}

pub(crate) fn validate_store_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    super::snapshot_closure::validate_snapshot_schema_and_events(snapshot, stage)?;
    for (ns, docs) in &snapshot.json {
        if lookup_json_namespace(ns).is_none() {
            return Err(Error::config(
                stage,
                format!("unknown or forbidden legacy json namespace: {ns}"),
            ));
        }
        for (k, v) in docs {
            admit_store_json_document(ns, k, v, stage)?;
        }
    }
    for (ns, blobs) in &snapshot.blobs {
        if lookup_blob_namespace(ns).is_none() {
            return Err(Error::config(
                stage,
                format!("unknown or forbidden blob namespace: {ns}"),
            ));
        }
        for k in blobs.keys() {
            validate_blob_admission_key(ns, k, stage)?;
        }
    }

    validate_facet_snapshot_closure(snapshot, stage)?;
    validate_evidence_snapshot_closure(snapshot, capacity, stage)?;
    validate_governance_binding_snapshot_closure(snapshot)?;
    super::snapshot_closure::validate_graph_snapshot_closure(snapshot, stage)?;
    super::snapshot_closure::validate_typed_scope_roots_snapshot_closure(
        snapshot, capacity, stage,
    )?;
    super::soul_snapshot_closure::validate_subject_soul_snapshot_closure(snapshot, stage)?;
    Ok(())
}

pub(crate) fn validate_store_snapshot_for_import(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    const STAGE: &str = "store_snapshot_import";
    super::snapshot_closure::validate_snapshot_schema_and_events(snapshot, STAGE)?;
    super::snapshot_closure::validate_snapshot_byte_budget(
        snapshot,
        capacity.import_max_bytes,
        "import",
    )?;
    validate_store_snapshot_closure(snapshot, capacity, STAGE)
}

fn validate_facet_snapshot_closure(snapshot: &StoreSnapshot, stage: &'static str) -> Result<()> {
    let facet_docs_map = snapshot.json.get(MEMORY_FACET_INDEX_NAMESPACE);
    let posting_map = snapshot.json.get(MEMORY_FACET_POSTING_NAMESPACE);
    let mut manifests = BTreeMap::<(String, String), MemoryFacetIndexManifest>::new();
    let mut postings = BTreeMap::<String, MemoryFacetPostingDoc>::new();

    if let Some(map) = posting_map {
        for (k, v) in map {
            if v.get("posting_revisions").is_some() {
                let manifest: MemoryFacetIndexManifest =
                    bm_core::compact_runtime::json::from_value_ref(v)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                manifests.insert(
                    (
                        manifest.memory_space_id.clone(),
                        manifest.subject_id.clone(),
                    ),
                    manifest,
                );
            } else {
                let posting: MemoryFacetPostingDoc =
                    bm_core::compact_runtime::json::from_value_ref(v)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                postings.insert(k.clone(), posting);
            }
        }
    }

    let mut expected_owners_by_scope =
        BTreeMap::<(String, String), BTreeSet<MemoryFacetOwnerVersion>>::new();
    let mut expected_postings_by_scope =
        BTreeMap::<(String, String), BTreeMap<String, BTreeSet<MemoryFacetOwnerVersion>>>::new();
    if let Some(map) = facet_docs_map {
        for v in map.values() {
            let doc: MemoryFacetIndexDoc = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            if !doc.privacy.projection_content_allowed() || doc.status != MemoryFacetStatus::Active
            {
                continue;
            }
            let scope_id = match doc.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => doc.memory_space_id.clone(),
                GovernedMemoryOwnerPlane::EvidenceDocument => doc
                    .subject_ids
                    .first()
                    .cloned()
                    .unwrap_or_else(|| doc.memory_space_id.clone()),
                _ => continue,
            };
            let pkeys = doc
                .posting_keys_for_subject(&scope_id)
                .map_err(|_| Error::config(stage, "memory_facet_posting_exact_closure_drift"))?;
            if pkeys.is_empty() {
                continue;
            }
            let scope = (doc.memory_space_id.clone(), scope_id);
            let owner_ver = MemoryFacetOwnerVersion {
                owner_ref: doc.owner_ref,
                owner_revision: doc.owner_revision,
                facet_index_revision: doc.facet_index_revision,
            };
            expected_owners_by_scope
                .entry(scope.clone())
                .or_default()
                .insert(owner_ver.clone());
            let scope_postings = expected_postings_by_scope.entry(scope).or_default();
            for pk in pkeys {
                scope_postings
                    .entry(pk)
                    .or_default()
                    .insert(owner_ver.clone());
            }
        }
    }

    if expected_owners_by_scope.len() != manifests.len()
        || expected_owners_by_scope
            .keys()
            .any(|scope| !manifests.contains_key(scope))
    {
        return Err(Error::config(
            stage,
            "memory_facet_manifest_exact_closure_drift",
        ));
    }

    let mut matched_posting_keys = BTreeSet::<&str>::new();
    for (scope, manifest) in &manifests {
        let actual = expected_owners_by_scope.get(scope);
        let expected_postings = expected_postings_by_scope.get(scope);
        let expected: BTreeSet<MemoryFacetOwnerVersion> =
            manifest.owner_versions.iter().cloned().collect();
        let manifest_pkeys: BTreeSet<&str> = manifest
            .posting_revisions
            .iter()
            .map(|r| r.posting_key.as_str())
            .collect();
        let derived_pkeys_match = expected_postings.is_some_and(|m| {
            m.len() == manifest_pkeys.len() && m.keys().all(|k| manifest_pkeys.contains(k.as_str()))
        });
        if manifest.owner_doc_count != manifest.owner_versions.len()
            || manifest.posting_doc_count != manifest.posting_revisions.len()
            || manifest_pkeys.len() != manifest.posting_revisions.len()
            || actual.is_none_or(|set| set != &expected)
            || !derived_pkeys_match
        {
            return Err(Error::config(
                stage,
                "memory_facet_manifest_exact_closure_drift",
            ));
        }
        let expected_postings = expected_postings.expect("verified above");
        for posting_rev in &manifest.posting_revisions {
            let Some(posting) = postings.get(&posting_rev.posting_key) else {
                return Err(Error::config(
                    stage,
                    "memory_facet_posting_exact_closure_drift",
                ));
            };
            let posting_owners: BTreeSet<MemoryFacetOwnerVersion> =
                posting.owner_versions.iter().cloned().collect();
            let derived_owners_match = expected_postings
                .get(&posting_rev.posting_key)
                .is_some_and(|exp| exp == &posting_owners);
            if posting.revision != posting_rev.revision
                || !derived_owners_match
                || bm_core::memory::validate_memory_facet_posting(
                    &manifest.memory_space_id,
                    &manifest.subject_id,
                    manifest,
                    posting,
                )
                .is_err()
            {
                return Err(Error::config(
                    stage,
                    "memory_facet_posting_exact_closure_drift",
                ));
            }
            matched_posting_keys.insert(posting_rev.posting_key.as_str());
        }
    }
    if matched_posting_keys.len() != postings.len() {
        return Err(Error::config(
            stage,
            "memory_facet_posting_exact_closure_drift",
        ));
    }
    Ok(())
}

fn validate_evidence_snapshot_closure(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
    stage: &'static str,
) -> Result<()> {
    let mut owners = BTreeMap::<String, GovernedEvidenceDocument>::new();
    let mut claims = BTreeMap::<String, GovernedEvidenceSourceRef>::new();
    let mut manifests = BTreeMap::<String, GovernedEvidenceSourceClaimManifest>::new();

    if let Some(map) = snapshot.json.get(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE) {
        for (k, v) in map {
            let doc: GovernedEvidenceDocument = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            owners.insert(k.clone(), doc);
        }
    }
    if let Some(map) = snapshot.json.get(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE) {
        for (k, v) in map {
            let claim: GovernedEvidenceSourceRef =
                bm_core::compact_runtime::json::from_value_ref(v)
                    .map_err(|e| Error::config(stage, e.to_string()))?;
            claims.insert(k.clone(), claim);
        }
    }
    if let Some(map) = snapshot
        .json
        .get(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE)
    {
        for (k, v) in map {
            let m: GovernedEvidenceSourceClaimManifest =
                bm_core::compact_runtime::json::from_value_ref(v)
                    .map_err(|e| Error::config(stage, e.to_string()))?;
            m.validate_exact(
                &m.memory_space_id,
                &m.mounted_subject_id,
                m.owner_claim_bindings.clone(),
                capacity.kv_max_entries.max(1),
            )
            .map_err(|e| Error::config(stage, e.to_string()))?;
            manifests.insert(k.clone(), m);
        }
    }

    let mut matched_claims = BTreeSet::new();
    for (owner_key, doc) in &owners {
        let expected_claim = governed_evidence_source_ref_from_document(doc)
            .map_err(|e| Error::config(stage, e.to_string()))?;
        let Some(claim) = claims.get(&expected_claim.physical_key) else {
            return Err(Error::config(
                stage,
                "governed evidence document is missing its typed source claim",
            ));
        };
        validate_governed_evidence_source_ref(doc, claim)
            .map_err(|e| Error::config(stage, format!("{e:?}")))?;
        let actual_binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(doc, claim)
            .map_err(|e| Error::config(stage, e.to_string()))?;
        let manifest_key = governed_evidence_source_claim_manifest_key(
            &doc.memory_space_id,
            &doc.mounted_subject_id,
        )
        .map_err(|e| Error::config(stage, e.to_string()))?;
        let Some(manifest) = manifests.get(&manifest_key) else {
            return Err(Error::config(
                stage,
                "governed evidence document is missing its scope claim manifest",
            ));
        };
        if manifest.binding_for_owner(owner_key) != Some(&actual_binding) {
            return Err(Error::config(
                stage,
                "governed evidence owner/claim differs from its manifest binding",
            ));
        }
        matched_claims.insert(expected_claim.physical_key);
    }
    if claims.len() != matched_claims.len() {
        return Err(Error::config(
            stage,
            "governed evidence snapshot contains orphan source claims",
        ));
    }
    for manifest in manifests.values() {
        for binding in &manifest.owner_claim_bindings {
            if !owners.contains_key(&binding.owner_physical_key)
                || !claims.contains_key(&binding.claim_physical_key)
            {
                return Err(Error::config(
                    stage,
                    "governed evidence manifest references a missing owner or claim",
                ));
            }
        }
    }
    Ok(())
}

fn validate_governance_binding_snapshot_closure(snapshot: &StoreSnapshot) -> Result<()> {
    let Some(jobs) = snapshot.json.get(POST_TURN_GOVERNANCE_JOB_NAMESPACE) else {
        return Ok(());
    };
    let bindings = snapshot
        .json
        .get(POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE);
    for raw in jobs.values() {
        let job: PostTurnGovernanceJob = bm_core::compact_runtime::json::from_value_ref(raw)
            .map_err(|e| Error::config("post_turn_governance_closure", e.to_string()))?;
        if let PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        } = &job.execution_binding
        {
            let key = format!("{binding_id}:{binding_revision}");
            if !bindings.is_some_and(|map| map.contains_key(&key)) {
                return Err(Error::config(
                    "post_turn_governance_closure",
                    format!(
                        "bound governance job {} is missing exact binding snapshot {key}",
                        job.job_id
                    ),
                ));
            }
        }
    }
    Ok(())
}
