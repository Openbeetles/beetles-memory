//! `RecallDomainVerifier` implementing `DomainMaintenanceHook::verify_domain` across all
//! 5 recall domain blocks (typed recall indexes, manifests/bindings, long-term versions,
//! procedural skills/experiences, and graph/facet closures).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    governed_evidence_source_ref_from_document, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    scoped_long_term_control_storage_key, validate_governed_evidence_document,
    validate_governed_evidence_source_ref, validate_long_term_scope_manifest_root,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, LongTermControlOperation,
    LongTermMemoryControlRevision, LongTermMemoryHeadManifest, LongTermMemoryTombstone,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, VerifiedPurgedCrossOwnerSuccessor,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
};
use bm_core::Result;
use sha2::{Digest, Sha256};

use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::error::SqliteVerificationFinding;

use super::index::{
    decode_typed_recall_index, ActiveTaskRunByChatIndex, ArchiveRecallAddress,
    ContinuityCapsuleScopeIndex, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, RecallIndexAddressKind, TaskLearningByChatIndex,
    TypedRecallIndex,
};
use super::manifests::{
    control_plane_scope_manifest_key, governed_evidence_source_claim_manifest_key, json_sha256,
    recall_owner_scope_binding_key, ControlPlaneScopeManifest, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, RecallOwnerScopeBinding,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
    RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use super::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};

use super::verify_closures::{verify_graph_and_facet_closures, verify_procedural_closures};

pub(crate) struct RecallDomainVerifier;

impl DomainMaintenanceHook for RecallDomainVerifier {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        let mut findings = Vec::new();
        verify_typed_recall_indexes(snapshot, &mut findings)?;
        verify_control_and_binding_manifests(snapshot, &mut findings)?;
        verify_long_term_version_closures(snapshot, &mut findings)?;
        verify_procedural_closures(snapshot, &mut findings)?;
        verify_graph_and_facet_closures(snapshot, &mut findings)?;
        Ok(findings)
    }
}

pub(super) fn push(
    findings: &mut Vec<SqliteVerificationFinding>,
    stage: &'static str,
    namespace: &'static str,
) {
    findings.push(SqliteVerificationFinding {
        stage,
        namespace: Some(namespace.to_string()),
        row_id: None,
        derived_index: false,
    });
}

fn verify_typed_recall_indexes(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    verify_one_index_ns::<ConversationRecallManifest>(snap, findings)?;
    verify_one_index_ns::<ConversationTranscriptPageIndex>(snap, findings)?;
    verify_one_index_ns::<ConversationTranscriptAuxManifest>(snap, findings)?;
    verify_one_index_ns::<ArchiveRecallAddress>(snap, findings)?;
    verify_one_index_ns::<ContinuityCapsuleScopeIndex>(snap, findings)?;
    verify_one_index_ns::<ActiveTaskRunByChatIndex>(snap, findings)?;
    verify_one_index_ns::<TaskLearningByChatIndex>(snap, findings)?;
    Ok(())
}

fn verify_one_index_ns<T: TypedRecallIndex>(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    for (key, value) in snap.list_json_prefix(T::NAMESPACE, "")? {
        let Ok(index) = decode_typed_recall_index::<T>(&key, value) else {
            push(findings, "recall_index_invalid", T::NAMESPACE);
            continue;
        };
        for entry in index.entries() {
            let observed = match entry.kind {
                RecallIndexAddressKind::Json => {
                    let Some(owner) = snap.get_json(&entry.namespace, &entry.key)? else {
                        push(findings, "recall_index_missing_owner", T::NAMESPACE);
                        continue;
                    };
                    let Ok(bytes) = bm_core::compact_runtime::json::to_vec(&owner) else {
                        push(findings, "recall_index_owner_encode", T::NAMESPACE);
                        continue;
                    };
                    format!("sha256:{:x}", Sha256::digest(&bytes))
                }
                RecallIndexAddressKind::Blob => {
                    let Some(bytes) = snap.get_blob(&entry.namespace, &entry.key)? else {
                        push(findings, "recall_index_missing_owner", T::NAMESPACE);
                        continue;
                    };
                    format!("sha256:{:x}", Sha256::digest(&bytes))
                }
            };
            if observed != entry.content_sha256 {
                push(findings, "recall_index_owner_digest_drift", T::NAMESPACE);
            }
        }
    }
    Ok(())
}

fn verify_control_and_binding_manifests(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    for (key, val) in snap.list_json_prefix(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, "")? {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(val)
        else {
            push(
                findings,
                "control_plane_scope_manifest_invalid",
                CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let expected_key = control_plane_scope_manifest_key(
            &manifest.memory_space_id,
            &manifest.mounted_subject_id,
        );
        if expected_key.ok().as_deref() != Some(key.as_str())
            || manifest.validate(manifest.entry_count.max(1)).is_err()
        {
            push(
                findings,
                "control_plane_scope_manifest_invalid",
                CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        }
        for entry in &manifest.entries {
            let Some(doc) = snap.get_json(&entry.namespace, &entry.key)? else {
                push(
                    findings,
                    "control_plane_entry_missing",
                    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
                );
                continue;
            };
            if entry.validate_value(&doc).is_err() {
                push(
                    findings,
                    "control_plane_entry_digest_drift",
                    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
                );
            }
        }
    }

    for (key, val) in snap.list_json_prefix(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, "")? {
        let Ok(binding) =
            bm_core::compact_runtime::json::from_value::<RecallOwnerScopeBinding>(val)
        else {
            push(
                findings,
                "recall_owner_scope_binding_invalid",
                RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
            );
            continue;
        };
        let expected_key = recall_owner_scope_binding_key(
            &binding.owner_kind,
            &binding.owner_namespace,
            &binding.owner_key,
        );
        if expected_key.ok().as_deref() != Some(key.as_str()) || binding.validate().is_err() {
            push(
                findings,
                "recall_owner_scope_binding_invalid",
                RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
            );
            continue;
        }
        let actual_digest = match binding.owner_kind.as_str() {
            "json" => snap
                .get_json(&binding.owner_namespace, &binding.owner_key)?
                .and_then(|v| json_sha256(&v, "recall_owner_scope_binding").ok()),
            "blob" => snap
                .get_blob(&binding.owner_namespace, &binding.owner_key)?
                .map(|b| format!("sha256:{:x}", Sha256::digest(&b))),
            _ => None,
        };
        if actual_digest.as_deref() != Some(binding.owner_content_sha256.as_str()) {
            push(
                findings,
                "recall_owner_scope_binding_owner_drift",
                RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
            );
        }
    }

    for (key, val) in
        snap.list_json_prefix(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, "")?
    {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceClaimManifest>(val)
        else {
            push(
                findings,
                "evidence_claim_manifest_invalid",
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let expected_key = governed_evidence_source_claim_manifest_key(
            &manifest.memory_space_id,
            &manifest.mounted_subject_id,
        );
        if expected_key.ok().as_deref() != Some(key.as_str())
            || manifest
                .validate_exact(
                    &manifest.memory_space_id,
                    &manifest.mounted_subject_id,
                    manifest.owner_claim_bindings.clone(),
                    manifest.owner_count.max(1),
                )
                .is_err()
        {
            push(
                findings,
                "evidence_claim_manifest_invalid",
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            );
            continue;
        }
        for binding in &manifest.owner_claim_bindings {
            let Some(doc_val) = snap.get_json(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &binding.owner_physical_key,
            )?
            else {
                push(
                    findings,
                    "evidence_claim_manifest_missing_owner",
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                );
                continue;
            };
            let Some(claim_val) = snap.get_json(
                GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                &binding.claim_physical_key,
            )?
            else {
                push(
                    findings,
                    "evidence_claim_manifest_missing_claim",
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                );
                continue;
            };
            let Ok(doc) =
                bm_core::compact_runtime::json::from_value::<GovernedEvidenceDocument>(doc_val)
            else {
                push(
                    findings,
                    "evidence_document_invalid",
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                );
                continue;
            };
            let Ok(claim) =
                bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceRef>(claim_val)
            else {
                push(
                    findings,
                    "evidence_source_ref_invalid",
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                );
                continue;
            };
            if validate_governed_evidence_document(&doc).is_err()
                || validate_governed_evidence_source_ref(&doc, &claim).is_err()
                || governed_evidence_source_ref_from_document(&doc)
                    .ok()
                    .map(|c| c.physical_key)
                    .as_deref()
                    != Some(binding.claim_physical_key.as_str())
                || GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim)
                    .ok()
                    .as_ref()
                    != Some(binding)
            {
                push(
                    findings,
                    "evidence_claim_binding_drift",
                    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                );
            }
        }
    }
    Ok(())
}

fn verify_long_term_version_closures(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    let mut covered_head_keys = BTreeSet::new();
    let mut covered_material_keys = BTreeSet::new();
    for (key, val) in snap.list_json_prefix(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, "")? {
        let Ok(root) =
            bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionScopeManifest>(val)
        else {
            push(
                findings,
                "long_term_scope_manifest_invalid",
                LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let expected_key =
            long_term_version_scope_manifest_key(&root.memory_space_id, &root.factual_owner_id);
        if expected_key.ok().as_deref() != Some(key.as_str())
            || validate_long_term_scope_manifest_root(
                &root,
                &root.memory_space_id,
                &root.factual_owner_id,
            )
            .is_err()
        {
            push(
                findings,
                "long_term_scope_manifest_invalid",
                LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        }
        let mut scope_ok = true;
        let mut scope_heads = Vec::with_capacity(root.head_bindings.len());
        let mut scope_materials = Vec::new();
        for binding in &root.head_bindings {
            let expected_head = long_term_version_head_key(
                &root.memory_space_id,
                &root.factual_owner_id,
                &binding.owner_ref,
            );
            if expected_head.ok().as_deref() != Some(binding.head_physical_key.as_str()) {
                push(
                    findings,
                    "long_term_head_key_drift",
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                );
                scope_ok = false;
                continue;
            }
            covered_head_keys.insert(binding.head_physical_key.clone());
            let Some(head_val) = snap.get_json(
                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                &binding.head_physical_key,
            )?
            else {
                push(
                    findings,
                    "long_term_head_missing",
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                );
                scope_ok = false;
                continue;
            };
            let Ok(head) =
                bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(head_val)
            else {
                push(
                    findings,
                    "long_term_head_invalid",
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                );
                scope_ok = false;
                continue;
            };
            if LongTermMemoryVersionHeadBinding::from_head(&head)
                .ok()
                .as_ref()
                != Some(binding)
            {
                push(
                    findings,
                    "long_term_head_binding_drift",
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                );
                scope_ok = false;
                continue;
            }
            for retained in &head.retained_revision_digests {
                let Ok(mat_key) = long_term_version_material_key(
                    &root.memory_space_id,
                    &root.factual_owner_id,
                    &head.owner_ref,
                    retained.owner_revision,
                ) else {
                    push(
                        findings,
                        "long_term_material_key_invalid",
                        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    );
                    scope_ok = false;
                    continue;
                };
                covered_material_keys.insert(mat_key.clone());
                let Some(mat_val) =
                    snap.get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &mat_key)?
                else {
                    push(
                        findings,
                        "long_term_material_missing",
                        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    );
                    scope_ok = false;
                    continue;
                };
                let Ok(mat) = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryVersionMaterial,
                >(mat_val) else {
                    push(
                        findings,
                        "long_term_material_invalid",
                        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    );
                    scope_ok = false;
                    continue;
                };
                if !mat.validate_contract().accepted
                    || mat.content_digest != retained.content_digest
                {
                    push(
                        findings,
                        "long_term_material_digest_drift",
                        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    );
                    scope_ok = false;
                } else {
                    scope_materials.push(mat);
                }
            }
            scope_heads.push(head);
        }
        let materials_by_ref: BTreeMap<_, _> = scope_materials
            .iter()
            .map(|m| (m.owner_revision_ref(), m))
            .collect();
        let head_owners: BTreeSet<_> = scope_heads.iter().map(|h| &h.owner_ref).collect();
        let mut scope_transitions = Vec::with_capacity(root.transition_bindings.len());
        let mut scope_purged_successors = Vec::new();
        for tb in &root.transition_bindings {
            let Some(ctrl_val) = snap.get_json(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &tb.control_revision_physical_key,
            )?
            else {
                push(
                    findings,
                    "long_term_control_revision_missing",
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                );
                scope_ok = false;
                continue;
            };
            let Ok(ctrl) = bm_core::compact_runtime::json::from_value::<
                LongTermMemoryControlRevision,
            >(ctrl_val) else {
                push(
                    findings,
                    "long_term_control_revision_invalid",
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                );
                scope_ok = false;
                continue;
            };
            let expected_ctrl_key = scoped_long_term_control_storage_key(
                &root.memory_space_id,
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &ctrl.revision_id,
            );
            let pred = materials_by_ref.get(&ctrl.transition.predecessor).copied();
            let succ = ctrl
                .transition
                .successor
                .as_ref()
                .and_then(|s| materials_by_ref.get(s).copied());
            if ctrl.validate_contract().is_err()
                || ctrl.memory_space_id != root.memory_space_id
                || ctrl.factual_owner_id != root.factual_owner_id
                || ctrl.transition.predecessor != tb.predecessor
                || expected_ctrl_key.ok().as_deref()
                    != Some(tb.control_revision_physical_key.as_str())
                || ctrl.content_digest != tb.control_revision_content_digest
                || pred.is_none_or(|p| ctrl.predecessor_material_digest != p.content_digest)
            {
                push(
                    findings,
                    "long_term_control_revision_drift",
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                );
                scope_ok = false;
                continue;
            }
            let pred_mat = pred.expect("checked pred is Some");
            if let (Some(succ_ref), None) = (ctrl.transition.successor.as_ref(), succ) {
                let verified = (!head_owners.contains(&succ_ref.owner_ref)
                    && !scope_materials
                        .iter()
                        .any(|m| m.owner_ref == succ_ref.owner_ref))
                .then(|| {
                    verify_purged_successor_in_snapshot(
                        snap,
                        &root.memory_space_id,
                        &ctrl,
                        pred_mat,
                        &succ_ref.owner_ref.owner_id,
                    )
                })
                .transpose()?
                .flatten();
                match verified {
                    Some(proof) => scope_purged_successors.push(proof),
                    None => {
                        push(
                            findings,
                            "long_term_control_revision_drift",
                            LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        );
                        scope_ok = false;
                        continue;
                    }
                }
            } else if ctrl.successor_material_digest.as_deref()
                != succ.map(|m| m.content_digest.as_str())
            {
                push(
                    findings,
                    "long_term_control_revision_drift",
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                );
                scope_ok = false;
                continue;
            }
            scope_transitions.push(ctrl.transition);
        }
        if scope_ok {
            let max_retained = scope_heads
                .iter()
                .map(|h| h.retained_revision_digests.len())
                .max()
                .unwrap_or(1)
                .max(1);
            let report = root.validate_exact(
                &scope_heads,
                &scope_materials,
                &scope_transitions,
                &root.transition_bindings,
                max_retained,
                &scope_purged_successors,
            );
            if !report.accepted {
                push(
                    findings,
                    "long_term_scope_closure_invalid",
                    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                );
            }
        }
    }
    for (head_key, head_val) in snap.list_json_prefix(LONG_TERM_HEAD_MANIFEST_NAMESPACE, "")? {
        if !covered_head_keys.contains(&head_key) {
            push(
                findings,
                "long_term_orphan_head",
                LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            );
        }
        if let Ok(head) =
            bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(head_val)
        {
            if let Ok(tomb_key) = scoped_long_term_control_storage_key(
                &head.memory_space_id,
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                &head.owner_ref.owner_id,
            ) {
                if let Some(tomb_val) =
                    snap.get_json(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &tomb_key)?
                {
                    let collision = bm_core::compact_runtime::json::from_value::<
                        LongTermMemoryTombstone,
                    >(tomb_val)
                    .map_or(true, |tomb| {
                        tomb.validate_contract().is_err()
                            || matches!(
                                tomb.operation,
                                LongTermControlOperation::Delete
                                    | LongTermControlOperation::ForgetByQuery
                            )
                            || (tomb.operation == LongTermControlOperation::Supersede
                                && head.terminal_transition_ref.is_none())
                    });
                    if collision {
                        push(
                            findings,
                            "long_term_tombstoned_live_head",
                            LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        );
                    }
                }
            }
        }
    }
    for (mat_key, _) in snap.list_json_prefix(LONG_TERM_VERSION_MATERIAL_NAMESPACE, "")? {
        if !covered_material_keys.contains(&mat_key) {
            push(
                findings,
                "long_term_orphan_material",
                LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            );
        }
    }
    Ok(())
}

fn verify_purged_successor_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    ctrl: &LongTermMemoryControlRevision,
    pred_mat: &LongTermMemoryVersionMaterial,
    successor_owner_id: &str,
) -> Result<Option<VerifiedPurgedCrossOwnerSuccessor>> {
    let Ok(tomb_key) = scoped_long_term_control_storage_key(
        memory_space_id,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        successor_owner_id,
    ) else {
        return Ok(None);
    };
    let Some(tomb_val) = snap.get_json(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &tomb_key)? else {
        return Ok(None);
    };
    let Ok(tomb) = bm_core::compact_runtime::json::from_value::<LongTermMemoryTombstone>(tomb_val)
    else {
        return Ok(None);
    };
    let mut succ_revs = Vec::with_capacity(tomb.purged_control_revision_ids.len());
    for rev_id in &tomb.purged_control_revision_ids {
        let Ok(rev_key) = scoped_long_term_control_storage_key(
            memory_space_id,
            LONG_TERM_CONTROL_REVISION_NAMESPACE,
            rev_id,
        ) else {
            return Ok(None);
        };
        let Some(rev_val) = snap.get_json(LONG_TERM_CONTROL_REVISION_NAMESPACE, &rev_key)? else {
            return Ok(None);
        };
        let Ok(rev) =
            bm_core::compact_runtime::json::from_value::<LongTermMemoryControlRevision>(rev_val)
        else {
            return Ok(None);
        };
        succ_revs.push(rev);
    }
    Ok(VerifiedPurgedCrossOwnerSuccessor::verify(ctrl, pred_mat, &tomb, &succ_revs).ok())
}
