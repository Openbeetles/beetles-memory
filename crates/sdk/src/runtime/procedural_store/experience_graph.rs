//! Snapshot-backed graph closure verification for `AgentToolExperience` and `RuntimeSkill`.
//!
//! Reuses single semantic owners in `recall_store::procedural_semantic` for governance
//! method application and semantic source verification.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    MemoryMutationOperationKind, MemoryMutationReceipt, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernanceMethodApplicationV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{
    runtime_skill_scope_manifest_key, validate_agent_tool_experience_owner_history,
    validate_agent_tool_experience_scope_closure, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_semantic::{
    verify_semantic_method_application_in_snapshot, verify_semantic_method_source_in_snapshot,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, StoreEventScope, StorePhysicalOwningScope, WriteBatch};

use super::experience::AgentToolExperienceStoreBudget;
use super::{
    build_json_overlay, decode, overlay_get, overlay_list_namespace,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

pub(crate) fn verify_stored_governance_method_in_snapshot(
    job: &PostTurnGovernanceJob,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    if job.status == PostTurnGovernanceJobStatusV2::Succeeded
        && job.receipt.as_ref().is_some_and(|r| {
            matches!(
                r.method_application,
                PostTurnGovernanceMethodApplicationV1::Applied { .. }
            )
        })
    {
        verify_semantic_method_application_in_snapshot(job, |ns, key| {
            Ok(read(ns, key)?.unwrap_or(Value::Null))
        })?;
    }
    Ok(())
}

pub(crate) fn validate_experience_graph_in_snapshot(
    snap: &dyn StorageSnapshot,
    budget: AgentToolExperienceStoreBudget,
    stage: &'static str,
) -> Result<()> {
    let empty = BTreeMap::new();
    validate_experience_graph_with_overlay(snap, &empty, None, budget, stage)
}

pub(crate) fn validate_experience_graph_with_overlay(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    target_scope: Option<(&str, &str)>,
    budget: AgentToolExperienceStoreBudget,
    stage: &'static str,
) -> Result<()> {
    if budget.max_owners_per_subject == 0
        || budget.max_revisions_per_owner == 0
        || budget.max_evidence_refs_per_owner == 0
    {
        return Err(Error::config(
            stage,
            "Agent Tool experience limits must be positive",
        ));
    }

    let in_scope = |space: &str, subject: &str| {
        target_scope.is_none_or(|(ts, tu)| space == ts && subject == tu)
    };
    let raw_materials =
        overlay_list_namespace(snap, overlay, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)?;
    let raw_heads = overlay_list_namespace(snap, overlay, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE)?;
    let raw_manifests = overlay_list_namespace(
        snap,
        overlay,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    )?;
    let raw_gov_jobs = overlay_list_namespace(snap, overlay, POST_TURN_GOVERNANCE_JOB_NAMESPACE)?;

    let mut scopes = BTreeSet::new();
    let mut materials = Vec::with_capacity(raw_materials.len());
    for (key, value) in &raw_materials {
        let material: AgentToolExperienceRevisionMaterialV4 = decode(value, stage)?;
        if !in_scope(
            &material.memory_space_id,
            material.owning_scope.mounted_subject_id(),
        ) {
            continue;
        }
        if material.physical_key != *key
            || !material.validate_contract().accepted
            || material.body.contribution_count() > budget.max_evidence_refs_per_owner
        {
            return Err(Error::config(
                stage,
                "invalid Agent Tool experience material",
            ));
        }
        scopes.insert((
            material.memory_space_id.clone(),
            material.owning_scope.clone(),
        ));
        materials.push(material);
    }

    let mut heads = Vec::with_capacity(raw_heads.len());
    for (key, value) in &raw_heads {
        let head: AgentToolExperienceOwnerHeadV3 = decode(value, stage)?;
        if !in_scope(
            &head.memory_space_id,
            head.owning_scope.mounted_subject_id(),
        ) {
            continue;
        }
        if head.physical_key != *key
            || !head.validate_contract().accepted
            || head.retained_revisions.len() > budget.max_revisions_per_owner
        {
            return Err(Error::config(
                stage,
                "invalid Agent Tool experience owner head",
            ));
        }
        scopes.insert((head.memory_space_id.clone(), head.owning_scope.clone()));
        heads.push(head);
    }

    let mut manifests = Vec::with_capacity(raw_manifests.len());
    for (key, value) in &raw_manifests {
        let manifest: AgentToolExperienceScopeManifestV1 = decode(value, stage)?;
        if !in_scope(
            &manifest.memory_space_id,
            manifest.owning_scope.mounted_subject_id(),
        ) {
            continue;
        }
        if manifest.physical_key != *key || manifest.bindings.is_empty() {
            return Err(Error::config(
                stage,
                "invalid Agent Tool experience scope manifest",
            ));
        }
        scopes.insert((
            manifest.memory_space_id.clone(),
            manifest.owning_scope.clone(),
        ));
        manifests.push(manifest);
    }

    // Validate retained Applied semantic governance jobs directly, including tombstoned methods.
    for value in raw_gov_jobs.values() {
        let job: PostTurnGovernanceJob = decode(value, stage)?;
        if !in_scope(
            &job.identity.memory_space_id,
            &job.identity.mounted_subject_id,
        ) {
            continue;
        }
        verify_stored_governance_method_in_snapshot(&job, |ns, key| {
            overlay_get(snap, overlay, ns, key)
        })?;
    }

    for material in &materials {
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
        {
            verify_semantic_method_source_in_snapshot(source, material, |ns, key| {
                Ok(overlay_get(snap, overlay, ns, key)?.unwrap_or(Value::Null))
            })?;
        }
    }

    for (memory_space_id, owning_scope) in scopes {
        let scope_materials = materials
            .iter()
            .filter(|material| {
                material.memory_space_id == memory_space_id && material.owning_scope == owning_scope
            })
            .cloned()
            .collect::<Vec<_>>();
        let scope_heads = heads
            .iter()
            .filter(|head| {
                head.memory_space_id == memory_space_id && head.owning_scope == owning_scope
            })
            .cloned()
            .collect::<Vec<_>>();
        let scope_manifests = manifests
            .iter()
            .filter(|manifest| {
                manifest.memory_space_id == memory_space_id && manifest.owning_scope == owning_scope
            })
            .collect::<Vec<_>>();
        if scope_heads.is_empty()
            || scope_heads.len() > budget.max_owners_per_subject
            || scope_manifests.len() != 1
        {
            return Err(Error::config(
                stage,
                "Agent Tool experience scope has an orphan, missing manifest, or capacity overflow",
            ));
        }
        for head in &scope_heads {
            let mut history = scope_materials
                .iter()
                .filter(|material| material.owner_ref == head.owner_ref)
                .cloned()
                .collect::<Vec<_>>();
            history.compact_sort_by_key(|material| material.owner_revision);
            if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
                if !history.is_empty() {
                    return Err(Error::config(
                        stage,
                        "tombstoned experience retains raw material",
                    ));
                }
                continue;
            }
            if history.len() != head.retained_revisions.len() {
                return Err(Error::config(
                    stage,
                    "Agent Tool experience head does not own the exact retained history",
                ));
            }
            validate_agent_tool_experience_owner_history(&history)?;
        }
        validate_agent_tool_experience_scope_closure(
            scope_manifests[0],
            &scope_heads,
            &scope_materials,
            budget.max_owners_per_subject,
        )?;
    }
    Ok(())
}

pub(crate) fn validate_agent_tool_experience_post_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &WriteBatch,
    budget: AgentToolExperienceStoreBudget,
) -> Result<()> {
    let stage = "agent_tool_experience_store_post_image";
    for mutation in &batch.mutations {
        if let Mutation::PutBlob { namespace, key, .. } = mutation {
            crate::runtime::scoped_adapters::json_admission::validate_blob_admission_key(
                namespace, key, stage,
            )?;
        }
    }
    let dedicated = [
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    ];
    if !batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if dedicated.contains(&namespace.as_str())
        )
    }) {
        return Ok(());
    }
    let mut receipts = Vec::new();
    if let Some(idem) = &batch.idempotency {
        receipts.push(idem.receipt.clone());
    }
    for mutation in &batch.mutations {
        if let Mutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE {
                receipts.push(decode::<MemoryMutationReceipt>(value, stage)?);
            }
        }
    }
    let lifecycle = receipts
        .iter()
        .any(|r| r.identity.operation_kind() == MemoryMutationOperationKind::ProceduralLifecycle);
    let mut counts = BTreeMap::<&str, usize>::new();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace, value, ..
            } if dedicated.contains(&namespace.as_str()) => {
                *counts.entry(namespace.as_str()).or_default() += 1;
                let exact_scope = match namespace.as_str() {
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                        let material: AgentToolExperienceRevisionMaterialV4 = decode(value, stage)?;
                        material.memory_space_id == scope.memory_space_id
                            && material.owning_scope.mounted_subject_id() == scope.subject_id
                    }
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
                        let head: AgentToolExperienceOwnerHeadV3 = decode(value, stage)?;
                        head.memory_space_id == scope.memory_space_id
                            && head.owning_scope.mounted_subject_id() == scope.subject_id
                            && head.state
                                == if lifecycle {
                                    AgentToolExperienceHeadStateV3::Tombstoned
                                } else {
                                    AgentToolExperienceHeadStateV3::Active
                                }
                    }
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE => {
                        let manifest: AgentToolExperienceScopeManifestV1 = decode(value, stage)?;
                        manifest.memory_space_id == scope.memory_space_id
                            && manifest.owning_scope.mounted_subject_id() == scope.subject_id
                    }
                    _ => unreachable!("dedicated namespace already matched"),
                };
                if !exact_scope {
                    return Err(Error::config(
                        stage,
                        "Agent Tool experience mutation crosses the operation subject scope",
                    ));
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if dedicated.contains(&namespace.as_str()) =>
            {
                if !lifecycle || namespace != AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
                    return Err(Error::config(
                        stage,
                        "only typed lifecycle may delete revision materials; owner commitments must remain",
                    ));
                }
                let Some(existing) = snap.get_json(namespace, key)? else {
                    if matches!(mutation, Mutation::DeleteJson { .. }) {
                        return Err(Error::config(
                            stage,
                            "deleted Agent Tool experience material is missing",
                        ));
                    }
                    continue;
                };
                let material: AgentToolExperienceRevisionMaterialV4 = decode(&existing, stage)?;
                if material.physical_key != *key
                    || material.memory_space_id != scope.memory_space_id
                    || material.owning_scope.mounted_subject_id() != scope.subject_id
                {
                    return Err(Error::config(
                        stage,
                        "Agent Tool experience deletion crosses the operation subject scope",
                    ));
                }
            }
            _ => {}
        }
    }
    let material_count = counts
        .get(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
        .copied()
        .unwrap_or(0);
    let head_count = counts
        .get(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE)
        .copied()
        .unwrap_or(0);
    let manifest_count = counts
        .get(AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE)
        .copied()
        .unwrap_or(0);
    if (!lifecycle && (material_count == 0 || material_count != head_count))
        || (lifecycle && (material_count != 0 || head_count == 0))
        || manifest_count != 1
    {
        return Err(Error::config(
            stage,
            "one procedural learning commit requires equal non-zero material/head writes and one final manifest",
        ));
    }
    let expected_kind = if lifecycle {
        MemoryMutationOperationKind::ProceduralLifecycle
    } else {
        MemoryMutationOperationKind::ProceduralLearning
    };
    let semantic_completion_authorized =
        crate::runtime::governance_store::validate_semantic_method_completion(
            snap,
            &scope.memory_space_id,
            &scope.subject_id,
            batch,
        )?;
    if (!semantic_completion_authorized
        && (receipts.len() != 1
            || receipts[0].identity.operation_kind() != expected_kind
            || receipts[0].identity.memory_space_id() != scope.memory_space_id
            || receipts[0].identity.mounted_subject_id() != scope.subject_id))
        || scope.physical_owning_scope
            != (StorePhysicalOwningScope::Subject {
                mounted_subject_id: scope.subject_id.clone(),
            })
    {
        return Err(Error::config(
            stage,
            "Agent Tool experience requires exact subject-scoped procedural-learning operation authority",
        ));
    }
    let overlay = build_json_overlay(&batch.mutations);
    validate_experience_graph_with_overlay(
        snap,
        &overlay,
        Some((scope.memory_space_id.as_str(), scope.subject_id.as_str())),
        budget,
        stage,
    )
}

pub(crate) fn validate_runtime_skill_owner_transitions_in_snapshot(
    snap: &dyn StorageSnapshot,
    mutations: &[Mutation],
) -> Result<()> {
    let stage = "memory_write_transaction_runtime_skill_post_image_invalid";
    for mutation in mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        else {
            continue;
        };
        if namespace != RUNTIME_SKILL_RECORD_NAMESPACE {
            continue;
        }
        let Some(old_raw) = snap.get_json(RUNTIME_SKILL_RECORD_NAMESPACE, key)? else {
            continue;
        };
        if &old_raw == value {
            continue;
        }
        let old: RuntimeSkillOwnerRecord = decode(&old_raw, stage)
            .map_err(|_| Error::config(stage, "invalid runtime skill transition image"))?;
        let new: RuntimeSkillOwnerRecord = decode(value, stage)
            .map_err(|_| Error::config(stage, "invalid runtime skill transition image"))?;
        old.validate_successor(&new)?;
    }
    Ok(())
}

pub(crate) fn validate_runtime_skill_scope_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    max_owners: usize,
    stage: &'static str,
) -> Result<()> {
    let raw_records = overlay_list_namespace(snap, overlay, RUNTIME_SKILL_RECORD_NAMESPACE)?;
    let mut records = Vec::new();
    for (key, value) in &raw_records {
        let record: RuntimeSkillOwnerRecord = decode(value, stage).map_err(|error| {
            Error::config(stage, format!("runtime skill owner decode failed: {error}"))
        })?;
        if record.physical_key != *key {
            return Err(Error::config(
                stage,
                "runtime skill owner physical key mismatch",
            ));
        }
        if record.memory_space_id == memory_space_id && record.owning_scope == *owning_scope {
            records.push(record);
        }
    }
    let bindings = records
        .iter()
        .map(RuntimeSkillOwnerBinding::from_record)
        .collect::<Result<Vec<_>>>()?;
    let manifest_key = runtime_skill_scope_manifest_key(memory_space_id, owning_scope)?;
    let manifest_value = overlay_get(
        snap,
        overlay,
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &manifest_key,
    )?;
    if bindings.is_empty() {
        if manifest_value.is_some() {
            return Err(Error::config(
                stage,
                "empty runtime skill scope must not retain a manifest",
            ));
        }
        return Ok(());
    }
    let manifest_value = manifest_value.ok_or_else(|| {
        Error::config(
            stage,
            "runtime skill owners require their exact scope manifest",
        )
    })?;
    let manifest: RuntimeSkillScopeManifest = decode(&manifest_value, stage).map_err(|error| {
        Error::config(
            stage,
            format!("runtime skill scope manifest decode failed: {error}"),
        )
    })?;
    manifest
        .validate_exact(memory_space_id, owning_scope, bindings, max_owners)
        .map_err(|error| Error::config(stage, error.to_string()))
}

#[allow(dead_code)]
pub(crate) fn validate_runtime_skill_store_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    max_owners: usize,
    stage: &'static str,
) -> Result<()> {
    if max_owners == 0 {
        return Err(Error::config(
            stage,
            "runtime skill footprint validation requires a positive pinned owner limit",
        ));
    }
    let mut scopes = BTreeSet::new();
    for (key, value) in snap.list_json_prefix(RUNTIME_SKILL_RECORD_NAMESPACE, "")? {
        let record: RuntimeSkillOwnerRecord = decode(&value, stage)?;
        if record.physical_key != key || !record.validate_contract().accepted {
            return Err(Error::config(
                stage,
                "invalid runtime skill owner record in store image",
            ));
        }
        scopes.insert((record.memory_space_id, record.owning_scope));
    }
    for (key, value) in snap.list_json_prefix(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, "")? {
        let manifest: RuntimeSkillScopeManifest = decode(&value, stage)?;
        let expected_key =
            runtime_skill_scope_manifest_key(&manifest.memory_space_id, &manifest.owning_scope)?;
        if expected_key != key {
            return Err(Error::config(
                stage,
                "runtime skill scope manifest physical key mismatch",
            ));
        }
        scopes.insert((manifest.memory_space_id, manifest.owning_scope));
    }
    let empty_overlay = BTreeMap::new();
    for (memory_space_id, owning_scope) in scopes {
        validate_runtime_skill_scope_image_in_snapshot(
            snap,
            &empty_overlay,
            &memory_space_id,
            &owning_scope,
            max_owners,
            stage,
        )?;
    }
    Ok(())
}

pub(crate) fn validate_runtime_skill_owner_post_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    mutations: &[Mutation],
    max_owners: usize,
) -> Result<()> {
    let stage = "memory_write_transaction_runtime_skill_post_image_invalid";
    let touches_runtime_skill = mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == RUNTIME_SKILL_RECORD_NAMESPACE
                    || namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
        )
    });
    if !touches_runtime_skill {
        return Ok(());
    }
    if max_owners == 0 {
        return Err(Error::config(
            stage,
            "typed runtime skill mutations require a positive request-pinned owner limit",
        ));
    }

    validate_runtime_skill_owner_transitions_in_snapshot(snap, mutations)?;

    let mut scopes = BTreeSet::<(String, RuntimeSkillOwningScope)>::new();
    for mutation in mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == RUNTIME_SKILL_RECORD_NAMESPACE
                || namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE =>
            {
                strict_collect_runtime_skill_scope(namespace, key, value, &mut scopes, stage)?;
                if let Some(before) = snap.get_json(namespace, key)? {
                    strict_collect_runtime_skill_scope(
                        namespace,
                        key,
                        &before,
                        &mut scopes,
                        stage,
                    )?;
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == RUNTIME_SKILL_RECORD_NAMESPACE
                    || namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE =>
            {
                if let Some(before) = snap.get_json(namespace, key)? {
                    strict_collect_runtime_skill_scope(
                        namespace,
                        key,
                        &before,
                        &mut scopes,
                        stage,
                    )?;
                }
            }
            _ => {}
        }
    }
    if scopes.is_empty() {
        return Err(Error::config(
            stage,
            "runtime skill mutation has no decodable physical owning scope",
        ));
    }
    let batch_owning_scope = match &scope.physical_owning_scope {
        StorePhysicalOwningScope::Subject { mounted_subject_id } => {
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.clone(),
            }
        }
        StorePhysicalOwningScope::SharedProgram => RuntimeSkillOwningScope::SharedProgram,
    };
    let overlay = build_json_overlay(mutations);
    for (memory_space_id, owning_scope) in scopes {
        if memory_space_id != scope.memory_space_id || owning_scope != batch_owning_scope {
            return Err(Error::config(
                stage,
                "runtime skill owner scope differs from the transaction physical authority",
            ));
        }
        validate_runtime_skill_scope_image_in_snapshot(
            snap,
            &overlay,
            &memory_space_id,
            &owning_scope,
            max_owners,
            stage,
        )?;
    }
    Ok(())
}

fn strict_collect_runtime_skill_scope(
    namespace: &str,
    key: &str,
    value: &Value,
    scopes: &mut BTreeSet<(String, RuntimeSkillOwningScope)>,
    stage: &'static str,
) -> Result<()> {
    if namespace == RUNTIME_SKILL_RECORD_NAMESPACE {
        let record: RuntimeSkillOwnerRecord = decode(value, stage).map_err(|error| {
            Error::config(stage, format!("runtime skill owner decode failed: {error}"))
        })?;
        if record.physical_key != key {
            return Err(Error::config(
                stage,
                "runtime skill owner physical key mismatch",
            ));
        }
        scopes.insert((record.memory_space_id, record.owning_scope));
    } else if namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE {
        let manifest: RuntimeSkillScopeManifest = decode(value, stage).map_err(|error| {
            Error::config(
                stage,
                format!("runtime skill scope manifest decode failed: {error}"),
            )
        })?;
        let expected_key =
            runtime_skill_scope_manifest_key(&manifest.memory_space_id, &manifest.owning_scope)?;
        if expected_key != key {
            return Err(Error::config(
                stage,
                "runtime skill scope manifest physical key mismatch",
            ));
        }
        scopes.insert((manifest.memory_space_id, manifest.owning_scope));
    }
    Ok(())
}
