//! Source authority is supplied by the SDK entry point, never by a serialized draft.
use super::*;
use bm_core::memory::{
    governed_evidence_source_locator_digest, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentSourceKind as Source,
};
use std::collections::HashMap;

pub(in crate::runtime) struct ReplacementFence {
    pub(in crate::runtime) expected: Option<String>,
}

fn conflict() -> Error {
    Error::conflict_code("evidence_document_ownership", "logical_source_conflict")
}

fn reserved(id: &str) -> bool {
    id.strip_prefix("local:")
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(root, path)| {
            root.len() == 64
                && root.bytes().all(|b| b.is_ascii_hexdigit())
                && (path.starts_with("path:") || path.starts_with("sha256:"))
        })
}

impl MemoryRuntime {
    pub(crate) fn local_part_identity(logical: &str, index: u16) -> (String, String) {
        let id = format!("{logical}#p{index:04}");
        let locator = format!("local-knowledge://{id}");
        (id, locator)
    }
}

fn verify_local(
    logical: &str,
    index: Option<u16>,
    id: &str,
    source: Source,
    digest: &str,
) -> Result<()> {
    let (expected, locator) =
        MemoryRuntime::local_part_identity(logical, index.ok_or_else(conflict)?);
    if !reserved(logical)
        || id != expected
        || source != Source::File
        || digest != governed_evidence_source_locator_digest(&locator)
    {
        return Err(conflict());
    }
    Ok(())
}

// The space and effective subject are already pinned by the validated target manifest.
type Group<'a> = (EvidenceDocumentScope, Option<&'a str>, &'a str);
fn admit<'a>(
    groups: &mut HashMap<Group<'a>, Source>,
    group: Group<'a>,
    source: Source,
) -> Result<()> {
    if groups
        .insert(group, source)
        .is_some_and(|previous| previous != source)
    {
        return Err(conflict());
    }
    Ok(())
}

fn admit_draft<'a>(
    groups: &mut HashMap<Group<'a>, Source>,
    part: &'a GovernedEvidenceDocumentDraft,
    local: bool,
) -> Result<()> {
    if local {
        verify_local(
            part.logical_document_id.as_deref().ok_or_else(conflict)?,
            part.part_index,
            &part.document_id,
            part.source_kind,
            &governed_evidence_source_locator_digest(&part.source_locator),
        )?;
    } else if reserved(&part.document_id)
        || part.logical_document_id.as_deref().is_some_and(reserved)
        || part.source_locator.starts_with("local-knowledge://")
    {
        return Err(conflict());
    }
    if let Some(logical) = part.logical_document_id.as_deref() {
        admit(
            groups,
            (part.scope, part.collection_id.as_deref(), logical),
            part.source_kind,
        )?;
    }
    Ok(())
}

pub(super) fn replacement_fence(
    request: &crate::MemoryLogicalEvidenceDocumentReplaceRequest,
    collection: Option<&str>,
    manifest: Option<&GovernedEvidenceSourceClaimManifest>,
    local_snapshot: Option<&[crate::MemoryEvidenceDocumentSummary]>,
    incoming: &BTreeMap<&str, &GovernedEvidenceDocumentDraft>,
) -> Result<ReplacementFence> {
    let local = local_snapshot.is_some();
    let logical = request.logical_document_id.as_str();
    if reserved(logical) != local {
        return Err(conflict());
    }
    let mut groups = HashMap::new();
    for part in &request.parts {
        admit_draft(&mut groups, part, local)?;
    }
    let mut expected = local_snapshot
        .unwrap_or_default()
        .iter()
        .map(|part| (part.document_id.as_str(), part))
        .collect::<HashMap<_, _>>();
    for binding in manifest.into_iter().flat_map(|m| &m.owner_claim_bindings) {
        if binding.scope != request.scope
            || binding.collection_id.as_deref() != collection
            || binding.logical_document_id.as_deref() != Some(logical)
        {
            if incoming.contains_key(binding.document_id.as_str()) {
                return Err(conflict());
            }
            continue;
        }
        if let Some(part) = incoming.get(binding.document_id.as_str()) {
            if binding.source_locator_digest
                != governed_evidence_source_locator_digest(&part.source_locator)
            {
                return Err(conflict());
            }
        }
        admit(
            &mut groups,
            (request.scope, collection, logical),
            binding.source_kind,
        )?;
        if local {
            verify_local(
                logical,
                binding.part_index,
                &binding.document_id,
                binding.source_kind,
                &binding.source_locator_digest,
            )?;
            let seen = expected
                .remove(binding.document_id.as_str())
                .ok_or_else(conflict)?;
            if seen.owner_revision != binding.owner_revision
                || seen.content_digest != binding.content_digest
                || seen.source_locator_digest != binding.source_locator_digest
                || seen.source_revision != binding.source_revision
            {
                return Err(conflict());
            }
        }
    }
    if !expected.is_empty() {
        return Err(conflict());
    }
    Ok(ReplacementFence {
        expected: manifest.map(|m| m.closure_digest.clone()),
    })
}

pub(in crate::runtime) fn validate_batch(
    manifest: Option<&GovernedEvidenceSourceClaimManifest>,
    mutations: &[MemoryEvidenceDocumentMutation],
    fence: Option<&ReplacementFence>,
) -> Result<()> {
    // The replacement already verified every part. Each successful batch advances this
    // expectation to its own post-image, never to a concurrently refreshed manifest.
    if let Some(fence) = fence {
        if manifest.map(|m| &m.closure_digest) != fence.expected.as_ref() {
            return Err(conflict());
        }
        return Ok(());
    }
    let mut groups = HashMap::new();
    let mut touched = HashMap::new();
    for mutation in mutations {
        match mutation {
            MemoryEvidenceDocumentMutation::Upsert { draft } => {
                admit_draft(&mut groups, draft, false)?;
                touched.insert(draft.document_id.as_str(), Some(draft.as_ref()));
            }
            MemoryEvidenceDocumentMutation::Delete { document_id, .. } => {
                if reserved(document_id) {
                    return Err(conflict());
                }
                touched.insert(document_id.as_str(), None);
            }
        }
    }
    let Some(manifest) = manifest else {
        return Ok(());
    };
    for old in &manifest.owner_claim_bindings {
        let Some(draft) = touched.get(old.document_id.as_str()) else {
            continue;
        };
        if let Some(draft) = draft {
            if draft.logical_document_id != old.logical_document_id
                || draft.collection_id != old.collection_id
                || draft.scope != old.scope
            {
                return Err(conflict());
            }
        }
        if let Some(logical) = old.logical_document_id.as_deref() {
            if reserved(logical) {
                return Err(conflict());
            }
            admit(
                &mut groups,
                (old.scope, old.collection_id.as_deref(), logical),
                old.source_kind,
            )?;
        }
    }
    for old in &manifest.owner_claim_bindings {
        if let Some(logical) = old.logical_document_id.as_deref() {
            if groups
                .get(&(old.scope, old.collection_id.as_deref(), logical))
                .is_some_and(|kind| *kind != old.source_kind)
            {
                return Err(conflict());
            }
        }
    }
    Ok(())
}

#[test]
fn existing_mixed_manifest_blocks_cleanup_even_if_file_kind_is_spoofed() {
    use bm_core::memory::{
        canonical_recall_evidence_group, governed_evidence_document_content_digest,
        MemoryEvidenceAuthority,
    };
    let logical = format!("local:{}:path:guide.md", "a".repeat(64));
    let scope = EvidenceDocumentScope::SubjectPrivate;
    let make_binding = |index, source, locator_override: Option<&str>| {
        let (id, mut locator) = MemoryRuntime::local_part_identity(&logical, index);
        if let Some(value) = locator_override {
            locator = value.to_string();
        }
        let group = canonical_recall_evidence_group("manual");
        let draft = GovernedEvidenceDocumentDraft {
            memory_space_id: "space".into(),
            mounted_subject_id: "agent".into(),
            document_id: id,
            scope,
            collection_id: Some("docs".into()),
            logical_document_id: Some(logical.clone()),
            part_index: Some(index),
            part_count: Some(2),
            valid_from: None,
            valid_until: None,
            source_kind: source,
            content_digest: governed_evidence_document_content_digest(
                &locator,
                &group,
                None,
                "manual body",
                &[],
            ),
            source_locator: locator,
            canonical_evidence_group: group,
            evidence_family_group: None,
            source_revision: 1,
            body: "manual body".into(),
            chunks: vec![],
            authority: MemoryEvidenceAuthority::WorldObservation,
            privacy: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
            observed_at: 1_800_000_000,
        };
        let GovernedEvidenceDocumentPlan::Created(doc) =
            plan_governed_evidence_document_upsert(None, &draft, 1_800_000_000, 1)
        else {
            panic!("invalid fixture")
        };
        let claim = governed_evidence_source_ref_from_document(&doc).unwrap();
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim).unwrap()
    };
    let request = crate::MemoryLogicalEvidenceDocumentReplaceRequest {
        memory_space_id: "space".into(),
        scope,
        collection_id: Some("docs".into()),
        logical_document_id: logical.clone(),
        parts: vec![],
    };
    for (source, locator) in [
        (Source::File, None),
        (Source::Api, Some("api://manual")),
        (Source::File, Some("file://different")),
    ] {
        let manifest = GovernedEvidenceSourceClaimManifest::build(
            "space",
            "agent",
            [
                make_binding(1, Source::File, None),
                make_binding(2, source, locator),
            ],
            64,
        )
        .unwrap();
        let seen = manifest
            .owner_claim_bindings
            .iter()
            .cloned()
            .map(|binding| summary_from_binding("space", "agent", binding))
            .collect::<Vec<_>>();
        let res = replacement_fence(
            &request,
            Some("docs"),
            Some(&manifest),
            Some(&seen),
            &BTreeMap::new(),
        );
        assert_eq!(res.is_ok(), locator.is_none());
    }
}
