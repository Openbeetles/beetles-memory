//! A retired owner's manifest is a forward index. On an offline inspection
//! prove its reverse direction too, under the same engine fence. Physical
//! owner keys are hashes, so page the selected namespaces once per request.
use super::*;
use crate::store_internal::{serialized_len, RUNTIME_SKILL_RECORD_NAMESPACE};
use bm_core::memory::{authorization::SubjectRef, ResidueCounts, ResidueSelection};
use bm_core::skills::{RuntimeSkillOwnerRecord, RuntimeSkillOwningScope};

impl StorePlatform {
    pub(crate) fn prove_retirement_inventory(
        &self,
        targets: &[SubjectRef],
        planes: ResidueSelection,
        counts: &ResidueCounts,
        budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let invalid =
            || Error::config_code("subject_erasure_repair_required", "owner_manifest_mismatch");
        let space = &targets.first().ok_or_else(invalid)?.space_id;
        let expected = targets
            .iter()
            .map(|r| (r.owner_component(), r.incarnation))
            .collect::<BTreeMap<_, _>>();
        let mut rows = budget.store_budget.kv_max_entries;
        let mut bytes = budget.store_budget.snapshot_max_bytes;
        let exceeded = || store_budget_error("retired owner inventory exceeds request budget");
        for (selected, ns, total) in [
            (
                planes.evidence,
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                counts.evidence,
            ),
            (
                planes.runtime_skills,
                RUNTIME_SKILL_RECORD_NAMESPACE,
                counts.runtime_skills,
            ),
        ] {
            if !selected {
                continue;
            }
            let mut remaining = total;
            let mut after = None;
            loop {
                let limit = 32.min(rows.saturating_add(1));
                let keys =
                    self.engine
                        .list_json_keys_by_prefix_window(ns, "", after.as_deref(), limit)?;
                rows = rows.checked_sub(keys.len()).ok_or_else(exceeded)?;
                if keys.is_empty() {
                    break;
                }
                let docs = self.read_json_docs_by_keys(ns, &keys)?;
                if docs.len() != keys.len() {
                    return Err(invalid());
                }
                for doc in docs {
                    bytes = bytes
                        .checked_sub(serialized_len(&doc)?)
                        .ok_or_else(exceeded)?;
                    if ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                        let owner: bm_core::memory::GovernedEvidenceDocument =
                            serde_json::from_value(doc.value).map_err(|_| invalid())?;
                        if owner.memory_space_id != *space
                            || owner.scope != bm_core::memory::EvidenceDocumentScope::SubjectPrivate
                        {
                            continue;
                        }
                        let Some(n) = expected.get(&owner.mounted_subject_id) else {
                            continue;
                        };
                        if owner.owner_incarnation != *n {
                            return Err(invalid());
                        }
                    } else {
                        let owner: RuntimeSkillOwnerRecord =
                            serde_json::from_value(doc.value).map_err(|_| invalid())?;
                        let RuntimeSkillOwningScope::Subject { mounted_subject_id } =
                            owner.owning_scope
                        else {
                            continue;
                        };
                        if owner.memory_space_id != *space
                            || !expected.contains_key(&mounted_subject_id)
                        {
                            continue;
                        }
                    }
                    remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
                }
                if keys.len() < limit {
                    break;
                }
                after = keys.into_iter().last();
            }
            if remaining != 0 {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
