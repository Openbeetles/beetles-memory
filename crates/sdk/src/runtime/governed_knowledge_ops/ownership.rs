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
    document_name: &str,
    local: bool,
) -> Result<()> {
    if local {
        verify_local(
            part.logical_document_id.as_deref().ok_or_else(conflict)?,
            part.part_index,
            document_name,
            part.source_kind,
            &governed_evidence_source_locator_digest(&part.source_locator),
        )?;
    } else if reserved(document_name)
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
        admit_draft(&mut groups, part, &part.document_id, local)?;
    }
    let mut expected = local_snapshot
        .unwrap_or_default()
        .iter()
        .map(|part| (part.document_id.as_str(), part))
        .collect::<HashMap<_, _>>();
    for (manifest, binding) in manifest
        .into_iter()
        .flat_map(|m| m.owner_claim_bindings.iter().map(move |b| (m, b)))
    {
        let name = binding.scope.document_name(
            &manifest.mounted_subject_id,
            binding.owner_incarnation,
            &binding.document_id,
        )?;
        if binding.scope != request.scope
            || binding.collection_id.as_deref() != collection
            || binding.logical_document_id.as_deref() != Some(logical)
        {
            if incoming.contains_key(name) {
                return Err(conflict());
            }
            continue;
        }
        if let Some(part) = incoming.get(name) {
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
                name,
                binding.source_kind,
                &binding.source_locator_digest,
            )?;
            let seen = expected.remove(name).ok_or_else(conflict)?;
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
    subject: &str,
    incarnation: u64,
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
                let name = draft
                    .scope
                    .document_name(subject, incarnation, &draft.document_id)?;
                admit_draft(&mut groups, draft, name, false)?;
                touched.insert(draft.document_id.as_str(), Some(draft.as_ref()));
            }
            MemoryEvidenceDocumentMutation::Delete { owner, scope } => {
                let document_id = &owner.owner_ref.owner_id;
                if reserved(scope.document_name(subject, incarnation, document_id)?) {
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

impl MemoryRuntime {
    /// A public name and a private name remain mutually exclusive even
    /// when a recreated subject occupies a different owner address. Fence
    /// both creation orders; neither scan nor rewrite historical documents.
    pub(in crate::runtime) fn evidence_creation_guards(
        &self,
        store: &StorePlatform,
        budget: &bm_core::budget::RuntimeBudgetReport,
        mutations: &[MemoryEvidenceDocumentMutation],
        existing: &BTreeMap<String, GovernedEvidenceDocument>,
    ) -> Result<Vec<StoreJsonPrecondition>> {
        let space = &self.config.memory_space_id;
        let mut excluded = BTreeSet::new();
        let mut predecessor_keys = BTreeSet::new();
        let cap = budget.store_working_set.max_transaction_addresses;
        let private = EvidenceDocumentScope::SubjectPrivate;
        for change in mutations {
            let MemoryEvidenceDocumentMutation::Upsert { draft } = change else {
                continue;
            };
            if existing.contains_key(&draft.document_id) {
                continue;
            }
            let active = self
                .config
                .subject_registry
                .active_ref(&draft.mounted_subject_id)?;
            let name = draft.scope.document_name(
                &draft.mounted_subject_id,
                active.incarnation,
                &draft.document_id,
            )?;
            if draft.scope == private && active.incarnation > 1 {
                // A new branch may start at the same business ID but may
                // not continue a preceding instance's source revision.
                if draft.source_revision > 1 {
                    let mut id = self.subject_registry().active_ref(self.subject_id())?;
                    for n in 1..id.incarnation {
                        id.incarnation = n;
                        let old = private.bind_document_id(&id.owner_component(), n, name)?;
                        predecessor_keys
                            .insert(scoped_governed_evidence_document_key(space, &old)?);
                        if predecessor_keys.len() > cap {
                            return Err(conflict());
                        }
                    }
                }
                // The global key may still contain a retired private row.
                // Only the Governor's actual claim is authoritative for sharing.
                if let Some(governor) = self.active_system_governor_subject_id() {
                    let key = governed_evidence_source_claim_manifest_key(space, governor)?;
                    excluded.insert((GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, key));
                }
            }
            if draft.scope == EvidenceDocumentScope::SpaceShared {
                for row in self.config.subject_registry.subjects.iter().filter(|s| {
                    s.incarnation > 1
                        && s.lifecycle_state == bm_core::memory::SubjectLifecycleState::Active
                }) {
                    let id = private.bind_document_id(&row.subject_id, row.incarnation, name)?;
                    excluded.insert((
                        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                        scoped_governed_evidence_document_key(space, &id)?,
                    ));
                    if excluded.len() > cap {
                        return Err(conflict());
                    }
                }
            }
        }
        if !predecessor_keys.is_empty()
            && !store
                .read_governed_evidence_owners_by_keys(
                    budget,
                    &predecessor_keys.into_iter().collect::<Vec<_>>(),
                )?
                .is_empty()
        {
            return Err(conflict());
        }
        if excluded.is_empty() {
            return Ok(Vec::new());
        }
        let mut checks = Vec::with_capacity(excluded.len());
        let (ns, _) = excluded.first().ok_or_else(conflict)?;
        let ns = *ns;
        let keys = excluded.into_iter().map(|(_, key)| key).collect::<Vec<_>>();
        let mut rows = store
            .read_json_docs_by_keys(ns, &keys)?
            .into_iter()
            .map(|d| (d.key, d.value))
            .collect::<BTreeMap<_, _>>();
        for key in keys {
            let value = rows.remove(&key);
            if let Some(raw) = &value {
                if ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                    return Err(conflict());
                }
                let manifest: GovernedEvidenceSourceClaimManifest =
                    serde_json::from_value(raw.clone()).map_err(|_| conflict())?;
                manifest.validate_exact(
                    space,
                    self.active_system_governor_subject_id()
                        .ok_or_else(conflict)?,
                    manifest.owner_claim_bindings.clone(),
                    store.capacity().kv_max_entries,
                )?;
                for mutation in mutations {
                    if let MemoryEvidenceDocumentMutation::Upsert { draft } = mutation {
                        let name = private.document_name(
                            &draft.mounted_subject_id,
                            self.config
                                .subject_registry
                                .active_ref(&draft.mounted_subject_id)?
                                .incarnation,
                            &draft.document_id,
                        )?;
                        if manifest
                            .binding_for_owner(&scoped_governed_evidence_document_key(space, name)?)
                            .is_some()
                        {
                            return Err(conflict());
                        }
                    }
                }
            }
            checks.push(json_precondition(ns, &key, value));
        }
        Ok(checks)
    }
}
