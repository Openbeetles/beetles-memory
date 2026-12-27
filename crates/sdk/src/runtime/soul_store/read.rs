//! Single-snapshot verified Subject Soul & Relationship Source reads over `MemoryStorage`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    governed_evidence_source_ref_from_document, project_settled_turn_record,
    validate_relationship_source_post_image, CoreRevisionLedger, GovernedEvidenceDocument,
    RelationshipSourceConstitutionV1, RelationshipSourceScopeManifestV1, SelfAuthoredCore,
    SoulTurnSourceAdmissionV1, SoulTurnSourcePurposeV1, SubjectSoulExpectedStateV1,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulManifestAddressV1,
    SubjectSoulOwnedDocumentV1, SubjectSoulOwnerV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulRelationshipProjectionV1,
    SubjectSoulRelationshipRuntimeInputV1, SubjectSoulRetainedMaterialV1,
    SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    TranscriptItemRecord, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::runtime::soul_store::keys::{
    relationship_source_revision_key, relationship_source_scope_key,
    subject_soul_relationship_projection_key, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::read_snapshot::read_subject_soul_in_snapshot;
use crate::runtime::soul_store::{
    compute_snapshot_state_digest, current_unix_secs, SoulStore, SubjectSoulStoreFailure,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE;
use crate::storage::types::Precondition;

pub(crate) fn decode_value<T: DeserializeOwned>(value: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|err| Error::config("subject_soul_decode", err.to_string()))
}

#[derive(Clone, Debug)]
pub(crate) struct SubjectSoulVerifiedStoreRead {
    pub(crate) outcome: SubjectSoulReadOutcomeV1,
    pub(crate) head: Option<SubjectSoulLifecycleHeadV1>,
    pub(crate) manifest: Option<SubjectSoulScopeManifestV1>,
    pub(crate) selected_material: Option<SubjectSoulRevisionMaterialV1>,
    pub(crate) current_material: Option<SubjectSoulRevisionMaterialV1>,
    pub(crate) current_core: Option<SelfAuthoredCore>,
    pub(crate) current_core_document: Option<SubjectSoulOwnedDocumentV1>,
    pub(crate) current_ledger: Option<CoreRevisionLedger>,
    pub(crate) current_ledger_document: Option<SubjectSoulOwnedDocumentV1>,
    pub(crate) closure_documents: Vec<((String, String), Value)>,
    pub(crate) relationship_sources: BTreeMap<String, Box<RelationshipSourceConstitutionV1>>,
    pub(crate) relationship_source_manifests: BTreeMap<String, RelationshipSourceScopeManifestV1>,
    pub(crate) snapshot_state_digest: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RelationshipSourceVerifiedStoreRead {
    pub(crate) source: RelationshipSourceConstitutionV1,
    pub(crate) manifest: RelationshipSourceScopeManifestV1,
    pub(crate) snapshot_state_digest: String,
}

impl SubjectSoulVerifiedStoreRead {
    /// Bind the turn to the same immutable Soul image used by projection.
    pub(crate) fn turn_source_admission(
        &self,
    ) -> std::result::Result<Option<SoulTurnSourceAdmissionV1>, SubjectSoulStoreFailure> {
        self.outcome
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let admission = match &self.outcome {
            SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                memory_space_id,
                subject_id,
                soul_id,
                closure_certificate_digest,
                ..
            } => {
                if self.head.is_some() || self.manifest.is_some() {
                    return Err(SubjectSoulStoreFailure::repair(
                        "pristine turn admission has persisted roots",
                    ));
                }
                SoulTurnSourceAdmissionV1 {
                    purpose: SoulTurnSourcePurposeV1::Growth,
                    owner: SubjectSoulOwnerV1 {
                        memory_space_id: memory_space_id.clone(),
                        subject_id: subject_id.clone(),
                        soul_id: soul_id.clone(),
                    },
                    basis: SubjectSoulExpectedStateV1::PristineAbsent {
                        closure_certificate_digest: closure_certificate_digest.clone(),
                    },
                }
            }
            SubjectSoulReadOutcomeV1::Verified { view }
                if matches!(
                    view.state,
                    SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Unseeded
                ) =>
            {
                let head = self.head.as_ref().ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("verified turn admission is missing head")
                })?;
                let manifest = self.manifest.as_ref().ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("verified turn admission is missing manifest")
                })?;
                if head.generation != view.generation
                    || head.state != view.state
                    || head.scope_manifest_digest != manifest.closure_digest
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "turn admission differs from verified Soul closure",
                    ));
                }
                SoulTurnSourceAdmissionV1 {
                    purpose: manifest
                        .source_review
                        .pending_basis()
                        .map(|basis| SoulTurnSourcePurposeV1::SourceReview { basis })
                        .unwrap_or(SoulTurnSourcePurposeV1::Growth),
                    owner: SubjectSoulOwnerV1 {
                        memory_space_id: head.memory_space_id.clone(),
                        subject_id: head.subject_id.clone(),
                        soul_id: head.soul_id.clone(),
                    },
                    basis: SubjectSoulExpectedStateV1::Exact {
                        generation: head.generation,
                        revision: head.current_revision,
                        lifecycle_state: head.state,
                        head_digest: head.head_digest.clone(),
                        manifest_digest: head.scope_manifest_digest.clone(),
                    },
                }
            }
            _ => return Ok(None),
        };
        admission
            .generation()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        Ok(Some(admission))
    }

    pub(crate) fn relationship_source(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<Option<RelationshipSourceConstitutionV1>, SubjectSoulStoreFailure>
    {
        let source = self
            .relationship_sources
            .get(relationship_id)
            .map(|v| (**v).clone());
        if let Some(source) = &source {
            source
                .validate_contract()
                .map_err(SubjectSoulStoreFailure::contract)?;
        }
        Ok(source)
    }

    pub(crate) fn relationship_runtime_input(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<Option<SubjectSoulRelationshipRuntimeInputV1>, SubjectSoulStoreFailure>
    {
        let Some(source) = self.relationship_source(relationship_id)? else {
            return Ok(None);
        };
        let mut stored_projection = None;
        for ((ns, _), val) in &self.closure_documents {
            if ns != SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
                continue;
            }
            let proj: SubjectSoulRelationshipProjectionV1 = decode_value(val)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid projection: {e}")))?;
            if proj.relationship_id != relationship_id {
                continue;
            }
            let exact_owner = self.head.as_ref().is_some_and(|head| {
                proj.memory_space_id == head.memory_space_id
                    && proj.subject_id == head.subject_id
                    && proj.soul_id == head.soul_id
            });
            if !exact_owner || stored_projection.replace(proj).is_some() {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection owner/cardinality is invalid",
                ));
            }
        }
        Ok(Some(SubjectSoulRelationshipRuntimeInputV1 {
            source,
            current_material: self.current_material.clone(),
            stored_projection,
        }))
    }

    pub(crate) fn relationship_projection(
        &self,
        relationship_id: &str,
    ) -> std::result::Result<
        Option<(
            SubjectSoulRelationshipProjectionV1,
            RelationshipSourceConstitutionV1,
        )>,
        SubjectSoulStoreFailure,
    > {
        let mut stored_projection = None;
        for ((ns, _), val) in &self.closure_documents {
            if ns != SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
                continue;
            }
            let proj: SubjectSoulRelationshipProjectionV1 = decode_value(val)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid projection: {e}")))?;
            if proj.relationship_id != relationship_id {
                continue;
            }
            let exact_owner = self.head.as_ref().is_some_and(|head| {
                proj.memory_space_id == head.memory_space_id
                    && proj.subject_id == head.subject_id
                    && proj.soul_id == head.soul_id
            });
            if !exact_owner || stored_projection.replace(proj).is_some() {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection owner/cardinality is invalid",
                ));
            }
        }
        let Some(proj) = stored_projection else {
            return Ok(None);
        };
        let source = self.relationship_source(relationship_id)?.ok_or_else(|| {
            SubjectSoulStoreFailure::repair("orphaned relationship projection without source")
        })?;
        let material = self.current_material.as_ref().ok_or_else(|| {
            SubjectSoulStoreFailure::repair("relationship projection missing Soul material")
        })?;
        proj.validate_contract(&source, material)
            .map_err(SubjectSoulStoreFailure::contract)?;
        if proj.relationship_source_revision != source.revision
            || proj.relationship_source_digest != source.content_digest
            || proj.soul_revision != material.revision
            || proj.soul_material_digest != material.content_digest
        {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship projection does not match verified roots",
            ));
        }
        Ok(Some((proj, source)))
    }

    pub(crate) fn relationship_projection_purge_preconditions(
        &self,
        purge_addresses: &[SubjectSoulManifestAddressV1],
    ) -> std::result::Result<Vec<Precondition>, SubjectSoulStoreFailure> {
        let head = self.head.as_ref().ok_or_else(|| {
            SubjectSoulStoreFailure::repair("projection purge requires a verified Soul root")
        })?;
        let mut rel_ids = BTreeSet::new();
        for addr in purge_addresses
            .iter()
            .filter(|a| a.namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE)
        {
            let val = self
                .closure_documents
                .iter()
                .find(|((ns, k), _)| ns == &addr.namespace && k == &addr.physical_key)
                .map(|(_, v)| v)
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("projection purge address outside closure")
                })?;
            let proj: SubjectSoulRelationshipProjectionV1 = decode_value(val)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid projection: {e}")))?;
            let canonical_key = subject_soul_relationship_projection_key(
                &proj.memory_space_id,
                &proj.subject_id,
                &proj.soul_id,
                &proj.relationship_id,
                proj.generation,
            )
            .map_err(SubjectSoulStoreFailure::from_store)?;
            if proj.memory_space_id != head.memory_space_id
                || proj.subject_id != head.subject_id
                || proj.soul_id != head.soul_id
                || proj.generation != head.generation
                || canonical_key != addr.physical_key
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "relationship projection purge owner/address mismatch",
                ));
            }
            rel_ids.insert(proj.relationship_id);
        }

        let mut preconditions = Vec::new();
        for rel_id in rel_ids {
            let source = self.relationship_sources.get(&rel_id).ok_or_else(|| {
                SubjectSoulStoreFailure::repair("projection purge missing relationship source")
            })?;
            let manifest = self
                .relationship_source_manifests
                .get(&rel_id)
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair(
                        "projection purge missing relationship manifest",
                    )
                })?;
            validate_relationship_source_post_image(source, manifest)
                .map_err(SubjectSoulStoreFailure::contract)?;
            let source_key =
                relationship_source_revision_key(&source.memory_space_id, &rel_id, source.revision)
                    .map_err(SubjectSoulStoreFailure::from_store)?;
            let manifest_key = relationship_source_scope_key(&manifest.memory_space_id, &rel_id)
                .map_err(SubjectSoulStoreFailure::from_store)?;
            preconditions.push(Precondition::JsonExact {
                namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key: source_key,
                expected: bm_core::compact_runtime::json::to_value(source)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?,
            });
            preconditions.push(Precondition::JsonExact {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key,
                expected: bm_core::compact_runtime::json::to_value(manifest)
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?,
            });
        }
        Ok(preconditions)
    }

    pub(crate) fn retained_withdrawal_materials(
        &self,
    ) -> Result<Vec<SubjectSoulRetainedMaterialV1>> {
        let Some(head) = &self.head else {
            return Ok(Vec::new());
        };
        head.retained_revision_refs
            .iter()
            .map(|key| {
                let value = self
                    .closure_documents
                    .iter()
                    .find(|((ns, k), _)| ns == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE && k == key)
                    .map(|(_, v)| v)
                    .ok_or_else(|| {
                        Error::config(
                            "subject_soul_closure",
                            "retained Soul source material is missing",
                        )
                    })?;
                Ok(SubjectSoulRetainedMaterialV1 {
                    physical_key: key.clone(),
                    material: decode_value(value)?,
                })
            })
            .collect()
    }

    pub(crate) fn references_evidence_deletion(
        &self,
        preconditions: &[Precondition],
    ) -> Result<bool> {
        let Some(manifest) = &self.manifest else {
            return Ok(false);
        };
        let retained = self.retained_withdrawal_materials()?;
        for condition in preconditions {
            let Precondition::JsonExact {
                namespace,
                expected,
                ..
            } = condition
            else {
                continue;
            };
            if namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                continue;
            }
            let doc: GovernedEvidenceDocument = decode_value(expected)?;
            if !doc.permits_subject_cognition() {
                continue;
            }
            let source =
                SubjectSoulSourceRefV1::Evidence(governed_evidence_source_ref_from_document(&doc)?);
            if has_live_source(manifest, &retained, &source) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(crate) fn has_live_source(
    manifest: &SubjectSoulScopeManifestV1,
    retained: &[SubjectSoulRetainedMaterialV1],
    source: &SubjectSoulSourceRefV1,
) -> bool {
    !manifest.source_review.withdrawn_sources.contains(source)
        && (manifest.entries.iter().any(|entry| {
            entry
                .source_lineage
                .iter()
                .any(|candidate| candidate == source)
        }) || retained.iter().any(|item| {
            item.material
                .source_lineage
                .iter()
                .any(|candidate| candidate == source)
        }))
}

/// Projects a settled `TranscriptTurnRecord` directly from a hydrated closure map.
pub(crate) fn project_turn_from_json_map(
    json: &BTreeMap<(String, String), Value>,
    header: &TranscriptTurnHeader,
) -> Result<TranscriptTurnRecord> {
    let mut items = Vec::new();
    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
        for seq in header.first_item_seq..=header.last_item_seq {
            let item_key =
                TranscriptItemRecord::storage_key_for(&header.key, &header.mounted_subject_id, seq);
            let Some(val) =
                json.get(&(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(), item_key))
            else {
                continue;
            };
            let item: TranscriptItemRecord = decode_value(val)?;
            if item.turn_id == header.turn_id {
                items.push(item);
            }
        }
        items.sort_by_key(|item| item.item_seq);
    }
    project_settled_turn_record(header, &items, |_| Ok(None))
}

impl SoulStore {
    pub(crate) fn read_verified_subject_soul(
        &self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        self.read_verified_subject_soul_for_autonomous_cycle(
            memory_space_id,
            soul_id,
            request,
            None,
            runtime_budget,
        )
    }

    pub(crate) fn read_verified_subject_soul_for_autonomous_cycle(
        &self,
        memory_space_id: &str,
        soul_id: &str,
        request: &SubjectSoulReadRequestV1,
        relationship_id: Option<&str>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
        request
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let mut out: Option<
            std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure>,
        > = None;
        self.storage
            .with_snapshot(|snap| {
                out = Some(read_subject_soul_in_snapshot(
                    &self.storage,
                    snap,
                    memory_space_id,
                    soul_id,
                    request,
                    relationship_id,
                ));
                Ok(())
            })
            .map_err(SubjectSoulStoreFailure::from_store)?;
        out.expect("snapshot closure produced Soul read")
    }

    pub(crate) fn read_verified_relationship_source(
        &self,
        memory_space_id: &str,
        relationship_id: &str,
        revision: Option<u64>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<RelationshipSourceVerifiedStoreRead, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let manifest_key = relationship_source_scope_key(memory_space_id, relationship_id)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let mut out: Option<
            std::result::Result<RelationshipSourceVerifiedStoreRead, SubjectSoulStoreFailure>,
        > = None;
        self.storage
            .with_snapshot(|snap| {
                out = Some(read_relationship_source_in_snapshot(
                    snap,
                    memory_space_id,
                    relationship_id,
                    &manifest_key,
                    revision,
                ));
                Ok(())
            })
            .map_err(SubjectSoulStoreFailure::from_store)?;
        out.expect("snapshot closure produced relationship read")
    }
}

pub(crate) fn read_relationship_source_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    relationship_id: &str,
    manifest_key: &str,
    revision: Option<u64>,
) -> std::result::Result<RelationshipSourceVerifiedStoreRead, SubjectSoulStoreFailure> {
    let manifest_val = snap
        .get_json(RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, manifest_key)
        .map_err(SubjectSoulStoreFailure::from_store)?
        .ok_or_else(|| SubjectSoulStoreFailure::repair("relationship source manifest not found"))?;
    let manifest: RelationshipSourceScopeManifestV1 = decode_value(&manifest_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid rel manifest: {e}")))?;
    manifest
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if manifest.memory_space_id != memory_space_id || manifest.relationship_id != relationship_id {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship manifest owner mismatch",
        ));
    }

    let target_rev = revision.unwrap_or(manifest.current_revision);
    let source_key = relationship_source_revision_key(memory_space_id, relationship_id, target_rev)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    if target_rev != manifest.current_revision
        && !manifest.retained_revision_refs.contains(&source_key)
    {
        return Err(SubjectSoulStoreFailure::repair(
            "requested relationship revision is not retained",
        ));
    }
    let source_val = snap
        .get_json(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, &source_key)
        .map_err(SubjectSoulStoreFailure::from_store)?
        .ok_or_else(|| {
            SubjectSoulStoreFailure::repair("relationship source revision document is missing")
        })?;
    let source: RelationshipSourceConstitutionV1 = decode_value(&source_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid rel source: {e}")))?;
    source
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if source.memory_space_id != memory_space_id
        || source.relationship_id != relationship_id
        || source.revision != target_rev
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship source owner/revision mismatch",
        ));
    }
    if target_rev == manifest.current_revision && source.content_digest != manifest.current_digest {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship current source digest differs from manifest",
        ));
    }
    let gen = snap
        .generation()
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let mut docs = BTreeMap::new();
    docs.insert(
        (
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest_key.to_string(),
        ),
        manifest_val,
    );
    docs.insert(
        (
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            source_key,
        ),
        source_val,
    );
    Ok(RelationshipSourceVerifiedStoreRead {
        source,
        manifest,
        snapshot_state_digest: compute_snapshot_state_digest(gen, &docs),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hydrate_relationship(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    subject_id: &str,
    relationship_id: &str,
    required: bool,
    closure_map: &mut BTreeMap<(String, String), Value>,
    rel_sources: &mut BTreeMap<String, Box<RelationshipSourceConstitutionV1>>,
    rel_manifests: &mut BTreeMap<String, RelationshipSourceScopeManifestV1>,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    if rel_sources.contains_key(relationship_id) {
        return Ok(());
    }
    let manifest_key = relationship_source_scope_key(memory_space_id, relationship_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let Some(manifest_val) = snap
        .get_json(RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, &manifest_key)
        .map_err(SubjectSoulStoreFailure::from_store)?
    else {
        if required {
            return Err(SubjectSoulStoreFailure::repair(format!(
                "projected relationship manifest is missing: {relationship_id}"
            )));
        }
        return Ok(());
    };
    let manifest: RelationshipSourceScopeManifestV1 = decode_value(&manifest_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid rel manifest: {e}")))?;
    manifest
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let source_key = relationship_source_revision_key(
        memory_space_id,
        relationship_id,
        manifest.current_revision,
    )
    .map_err(SubjectSoulStoreFailure::from_store)?;
    let source_val = snap
        .get_json(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, &source_key)
        .map_err(SubjectSoulStoreFailure::from_store)?
        .ok_or_else(|| {
            SubjectSoulStoreFailure::repair("relationship source current revision is missing")
        })?;
    let source: RelationshipSourceConstitutionV1 = decode_value(&source_val)
        .map_err(|e| SubjectSoulStoreFailure::repair(format!("invalid rel source: {e}")))?;
    validate_relationship_source_post_image(&source, &manifest)
        .map_err(SubjectSoulStoreFailure::contract)?;
    if source.mounted_subject_id != subject_id {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship source subject differs from mounted Soul subject",
        ));
    }
    for rev_key in &manifest.retained_revision_refs {
        let entry_key = (
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            rev_key.clone(),
        );
        let val = if let Some(existing) = closure_map.get(&entry_key) {
            existing.clone()
        } else {
            let fetched = snap
                .get_json(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, rev_key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("retained relationship revision is missing")
                })?;
            closure_map.insert(entry_key, fetched.clone());
            fetched
        };
        let rev_source: RelationshipSourceConstitutionV1 = decode_value(&val).map_err(|e| {
            SubjectSoulStoreFailure::repair(format!("invalid retained rel source: {e}"))
        })?;
        rev_source
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let expected_rev_key = relationship_source_revision_key(
            &rev_source.memory_space_id,
            &rev_source.relationship_id,
            rev_source.revision,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if expected_rev_key != *rev_key
            || rev_source.memory_space_id != memory_space_id
            || rev_source.relationship_id != relationship_id
            || rev_source.mounted_subject_id != subject_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "retained relationship revision owner or canonical key mismatch",
            ));
        }
    }
    closure_map.insert(
        (
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest_key,
        ),
        manifest_val,
    );
    closure_map.insert(
        (
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            source_key,
        ),
        source_val,
    );
    rel_sources.insert(relationship_id.to_string(), Box::new(source));
    rel_manifests.insert(relationship_id.to_string(), manifest);
    Ok(())
}
