//! Procedural, memory-graph, and memory-facet domain verification checks for `RecallDomainVerifier`.

use bm_core::memory::{
    memory_facet_manifest_key, memory_graph_scope_manifest_key,
    validate_memory_graph_scope_manifest, MemoryFacetIndexDoc, MemoryFacetIndexManifest,
    MemoryFacetPostingDoc, MemoryGraphBacklinkMembership, MemoryGraphEdgeMembership,
    MemoryGraphNodeMembership, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    agent_tool_experience_scope_manifest_key, runtime_skill_scope_manifest_key,
    validate_agent_tool_experience_scope_closure, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillScopeManifest,
};
use bm_core::Result;

use crate::storage::backend::StorageSnapshot;
use crate::storage::error::SqliteVerificationFinding;

use super::verify::push;
use super::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

pub(super) fn verify_procedural_closures(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    let mut seen_skill_keys = std::collections::BTreeSet::new();
    for (key, val) in snap.list_json_prefix(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, "")? {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<RuntimeSkillScopeManifest>(val)
        else {
            push(
                findings,
                "runtime_skill_manifest_invalid",
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let expected_key =
            runtime_skill_scope_manifest_key(&manifest.memory_space_id, &manifest.owning_scope);
        if expected_key.ok().as_deref() != Some(key.as_str()) {
            push(
                findings,
                "runtime_skill_manifest_key_drift",
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        }
        let mut bindings = Vec::with_capacity(manifest.owner_bindings.len());
        let mut ok = true;
        for b in &manifest.owner_bindings {
            let Some(rec_val) =
                snap.get_json(RUNTIME_SKILL_RECORD_NAMESPACE, &b.owner_physical_key)?
            else {
                push(
                    findings,
                    "runtime_skill_record_missing",
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                );
                ok = false;
                continue;
            };
            let Ok(rec) =
                bm_core::compact_runtime::json::from_value::<RuntimeSkillOwnerRecord>(rec_val)
            else {
                push(
                    findings,
                    "runtime_skill_record_invalid",
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                );
                ok = false;
                continue;
            };
            if let Ok(binding) = RuntimeSkillOwnerBinding::from_record(&rec) {
                seen_skill_keys.insert(b.owner_physical_key.clone());
                bindings.push(binding);
            } else {
                push(
                    findings,
                    "runtime_skill_binding_invalid",
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                );
                ok = false;
            }
        }
        if ok
            && manifest
                .validate_exact(
                    &manifest.memory_space_id,
                    &manifest.owning_scope,
                    bindings,
                    manifest.owner_count.max(1),
                )
                .is_err()
        {
            push(
                findings,
                "runtime_skill_manifest_closure_drift",
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            );
        }
    }
    for (rec_key, _) in snap.list_json_prefix(RUNTIME_SKILL_RECORD_NAMESPACE, "")? {
        if !seen_skill_keys.contains(&rec_key) {
            push(
                findings,
                "runtime_skill_orphan_record",
                RUNTIME_SKILL_RECORD_NAMESPACE,
            );
        }
    }

    let mut seen_ate_head_keys = std::collections::BTreeSet::new();
    let mut seen_ate_mat_keys = std::collections::BTreeSet::new();
    for (key, val) in snap.list_json_prefix(AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, "")? {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<AgentToolExperienceScopeManifestV1>(val)
        else {
            push(
                findings,
                "agent_tool_experience_manifest_invalid",
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        };
        let expected_key = agent_tool_experience_scope_manifest_key(
            &manifest.memory_space_id,
            &manifest.owning_scope,
        );
        if expected_key.ok().as_deref() != Some(key.as_str()) {
            push(
                findings,
                "agent_tool_experience_manifest_key_drift",
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            );
            continue;
        }
        let mut heads = Vec::with_capacity(manifest.bindings.len());
        let mut materials = Vec::new();
        let mut ok = true;
        for b in &manifest.bindings {
            let expected_head = agent_tool_experience_head_key(
                &manifest.memory_space_id,
                &manifest.owning_scope,
                &b.owner_ref,
            );
            if expected_head.ok().as_deref() != Some(b.head_key.as_str()) {
                push(
                    findings,
                    "agent_tool_experience_head_key_drift",
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                );
                ok = false;
                continue;
            }
            let Some(hval) = snap.get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &b.head_key)?
            else {
                push(
                    findings,
                    "agent_tool_experience_head_missing",
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                );
                ok = false;
                continue;
            };
            let Ok(head) =
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceOwnerHeadV3>(hval)
            else {
                push(
                    findings,
                    "agent_tool_experience_head_invalid",
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                );
                ok = false;
                continue;
            };
            if head.state != AgentToolExperienceHeadStateV3::Tombstoned {
                for r in &head.retained_revisions {
                    let expected_mat = agent_tool_experience_material_key(
                        &manifest.memory_space_id,
                        &manifest.owning_scope,
                        &head.owner_ref,
                        r.owner_revision,
                    );
                    if expected_mat.ok().as_deref() != Some(r.material_key.as_str()) {
                        push(
                            findings,
                            "agent_tool_experience_material_key_drift",
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        );
                        ok = false;
                        continue;
                    }
                    let Some(mval) =
                        snap.get_json(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &r.material_key)?
                    else {
                        push(
                            findings,
                            "agent_tool_experience_material_missing",
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        );
                        ok = false;
                        continue;
                    };
                    let Ok(mat) = bm_core::compact_runtime::json::from_value::<
                        AgentToolExperienceRevisionMaterialV4,
                    >(mval) else {
                        push(
                            findings,
                            "agent_tool_experience_material_invalid",
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        );
                        ok = false;
                        continue;
                    };
                    seen_ate_mat_keys.insert(r.material_key.clone());
                    materials.push(mat);
                }
            }
            seen_ate_head_keys.insert(b.head_key.clone());
            heads.push(head);
        }
        if ok
            && validate_agent_tool_experience_scope_closure(
                &manifest,
                &heads,
                &materials,
                manifest.owner_count.max(1),
            )
            .is_err()
        {
            push(
                findings,
                "agent_tool_experience_scope_closure_drift",
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            );
        }
    }
    for (head_key, _) in snap.list_json_prefix(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, "")? {
        if !seen_ate_head_keys.contains(&head_key) {
            push(
                findings,
                "agent_tool_experience_orphan_head",
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            );
        }
    }
    for (mat_key, _) in snap.list_json_prefix(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, "")? {
        if !seen_ate_mat_keys.contains(&mat_key) {
            push(
                findings,
                "agent_tool_experience_orphan_material",
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            );
        }
    }
    Ok(())
}

pub(super) fn verify_graph_and_facet_closures(
    snap: &dyn StorageSnapshot,
    findings: &mut Vec<SqliteVerificationFinding>,
) -> Result<()> {
    for (key, val) in snap.list_json_prefix(MEMORY_GRAPH_MANIFEST_NAMESPACE, "")? {
        let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<MemoryGraphScopeManifest>(val)
        else {
            push(
                findings,
                "graph_manifest_invalid",
                MEMORY_GRAPH_MANIFEST_NAMESPACE,
            );
            continue;
        };
        if memory_graph_scope_manifest_key(&manifest.memory_space_id, &manifest.mounted_subject_id)
            != key
            || !validate_memory_graph_scope_manifest(&manifest).verified
        {
            push(
                findings,
                "graph_manifest_invalid",
                MEMORY_GRAPH_MANIFEST_NAMESPACE,
            );
            continue;
        }
        if snap
            .get_json(
                MEMORY_GRAPH_REVISION_NAMESPACE,
                &manifest.revision.storage_key,
            )?
            .and_then(|v| {
                bm_core::compact_runtime::json::from_value::<MemoryGraphRevisionDoc>(v).ok()
            })
            .is_none()
        {
            push(
                findings,
                "graph_revision_missing",
                MEMORY_GRAPH_REVISION_NAMESPACE,
            );
        }
        for item in &manifest.node_memberships {
            match snap
                .get_json(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, &item.storage_key)?
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<MemoryGraphNodeMembership>(v).ok()
                }) {
                Some(doc) => {
                    if snap
                        .get_json(MEMORY_GRAPH_NODE_NAMESPACE, &doc.document_key)?
                        .is_none()
                    {
                        push(findings, "graph_node_missing", MEMORY_GRAPH_NODE_NAMESPACE);
                    }
                }
                None => push(
                    findings,
                    "graph_node_membership_missing",
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                ),
            }
        }
        for item in &manifest.edge_memberships {
            match snap
                .get_json(MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, &item.storage_key)?
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<MemoryGraphEdgeMembership>(v).ok()
                }) {
                Some(doc) => {
                    if snap
                        .get_json(MEMORY_GRAPH_EDGE_NAMESPACE, &doc.document_key)?
                        .is_none()
                    {
                        push(findings, "graph_edge_missing", MEMORY_GRAPH_EDGE_NAMESPACE);
                    }
                }
                None => push(
                    findings,
                    "graph_edge_membership_missing",
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                ),
            }
        }
        for item in &manifest.backlink_memberships {
            match snap
                .get_json(
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    &item.storage_key,
                )?
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<MemoryGraphBacklinkMembership>(v)
                        .ok()
                }) {
                Some(doc) => {
                    if snap
                        .get_json(MEMORY_GRAPH_BACKLINK_NAMESPACE, &doc.document_key)?
                        .is_none()
                    {
                        push(
                            findings,
                            "graph_backlink_missing",
                            MEMORY_GRAPH_BACKLINK_NAMESPACE,
                        );
                    }
                }
                None => push(
                    findings,
                    "graph_backlink_membership_missing",
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                ),
            }
        }
        for item in &manifest.recall_indexes {
            if snap
                .get_json(MEMORY_GRAPH_INDEX_NAMESPACE, &item.storage_key)?
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<MemoryGraphRecallIndexDoc>(v).ok()
                })
                .is_none()
            {
                push(
                    findings,
                    "graph_recall_index_missing",
                    MEMORY_GRAPH_INDEX_NAMESPACE,
                );
            }
        }
    }

    for (key, val) in snap.list_json_prefix(MEMORY_FACET_POSTING_NAMESPACE, "")? {
        if let Ok(manifest) =
            bm_core::compact_runtime::json::from_value::<MemoryFacetIndexManifest>(val.clone())
        {
            if memory_facet_manifest_key(&manifest.memory_space_id, &manifest.subject_id)
                .ok()
                .as_deref()
                != Some(key.as_str())
            {
                push(
                    findings,
                    "facet_manifest_key_drift",
                    MEMORY_FACET_POSTING_NAMESPACE,
                );
                continue;
            }
            for posting in &manifest.posting_revisions {
                if snap
                    .get_json(MEMORY_FACET_POSTING_NAMESPACE, &posting.posting_key)?
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<MemoryFacetPostingDoc>(v).ok()
                    })
                    .is_none()
                {
                    push(
                        findings,
                        "facet_posting_missing",
                        MEMORY_FACET_POSTING_NAMESPACE,
                    );
                }
            }
            for owner in &manifest.owner_versions {
                let Ok(owner_key) = bm_core::memory::scoped_memory_facet_owner_storage_key(
                    &manifest.memory_space_id,
                    &manifest.subject_id,
                    &owner.owner_ref,
                ) else {
                    push(
                        findings,
                        "facet_owner_key_invalid",
                        MEMORY_FACET_INDEX_NAMESPACE,
                    );
                    continue;
                };
                if snap
                    .get_json(MEMORY_FACET_INDEX_NAMESPACE, &owner_key)?
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<MemoryFacetIndexDoc>(v).ok()
                    })
                    .is_none()
                {
                    push(
                        findings,
                        "facet_owner_missing",
                        MEMORY_FACET_INDEX_NAMESPACE,
                    );
                }
            }
        } else if bm_core::compact_runtime::json::from_value::<MemoryFacetPostingDoc>(val).is_err()
        {
            push(
                findings,
                "facet_posting_invalid",
                MEMORY_FACET_POSTING_NAMESPACE,
            );
        }
    }
    Ok(())
}
