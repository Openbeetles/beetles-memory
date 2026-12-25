//! Use the same pinned read as the graph. A document and a matching claim
//! cannot by themselves prove membership in the current owning scope.
use super::*;

#[derive(Clone)]
pub(super) struct EvidenceDisplaySummary {
    pub(super) logical_document_id: Option<String>,
    pub(super) collection_id: Option<String>,
    pub(super) updated_at: u64,
    pub(super) projection_content_allowed: bool,
}

#[derive(Default)]
pub(super) struct EvidenceClaims {
    manifests: BTreeMap<String, GovernedEvidenceSourceClaimManifest>,
    expired: BTreeSet<String>,
    summaries: BTreeMap<String, EvidenceDisplaySummary>,
}

impl EvidenceClaims {
    pub(super) fn current(&self, owner: &str) -> bool {
        !self.expired.contains(owner)
    }

    pub(super) fn summary(&self, owner: &str) -> Option<&EvidenceDisplaySummary> {
        self.summaries.get(owner)
    }

    pub(super) fn materialize(
        &mut self,
        context: &mut RecallImmutableReadContext<'_>,
        space: &str,
        id: &str,
        now: u64,
        budget: &Budget<'_>,
    ) -> Result<bool> {
        let key = scoped_governed_evidence_document_key(space, id)?;
        let Some(value) = context.read_json_value(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &key)?
        else {
            return Ok(false);
        };
        budget.charge(&value)?;
        let Ok(document) = serde_json::from_value::<GovernedEvidenceDocument>(value) else {
            return Ok(false);
        };
        if document.memory_space_id != space
            || document.document_id != id
            || document.physical_key != key
        {
            return Ok(false);
        }
        let Ok(expected) = governed_evidence_source_ref_from_document(&document) else {
            return Ok(false);
        };
        // graph_owner_bindings_from_read_view validates this exact claim and
        // the caller's scope after materialization.
        let Some(claim) = context.read_json_value(
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            &expected.physical_key,
        )?
        else {
            return Ok(false);
        };
        budget.charge(&claim)?;
        let subject = &document.mounted_subject_id;
        if !self.manifests.contains_key(subject) {
            let Ok(root) = governed_evidence_source_claim_manifest_key(space, subject) else {
                return Ok(false);
            };
            let Some(value) = context
                .read_json_value(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, &root)?
            else {
                return Ok(false);
            };
            budget.charge(&value)?;
            let Ok(manifest) = serde_json::from_value::<GovernedEvidenceSourceClaimManifest>(value)
            else {
                return Ok(false);
            };
            let limit = budget.report.store_budget.kv_max_entries;
            if manifest.owner_count > limit || manifest.owner_claim_bindings.len() > limit {
                return Err(budget_exceeded());
            }
            if manifest
                .validate_exact(space, subject, manifest.owner_claim_bindings.clone(), limit)
                .is_err()
            {
                return Ok(false);
            }
            self.manifests.insert(subject.clone(), manifest);
        }
        let Ok(binding) =
            GovernedEvidenceOwnerClaimBinding::from_document_claim(&document, &expected)
        else {
            return Ok(false);
        };
        if self.manifests[subject].binding_for_owner(&key) != Some(&binding) {
            return Ok(false);
        }
        if !document.is_valid_at(now) {
            self.expired.insert(id.into());
        } else {
            self.summaries.insert(
                id.into(),
                EvidenceDisplaySummary {
                    logical_document_id: document.logical_document_id,
                    collection_id: document.collection_id,
                    updated_at: document.updated_at,
                    projection_content_allowed: document.privacy.projection_content_allowed(),
                },
            );
        }
        Ok(true)
    }
}
