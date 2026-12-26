use std::collections::{BTreeMap, BTreeSet};

use bm_core::error::{Error, Result};
use bm_core::memory::{
    scoped_long_term_control_storage_key, GovernedOwnerRevisionRef, GovernedOwnerTermination,
    LongTermMemoryControlRevision, LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, LONG_TERM_CONTROL_REVISION_NAMESPACE,
};

use crate::store_internal::platform::{
    batch_json_keys, long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, BackendTransactionState,
};
use crate::store_internal::StoreMutationBatch;

pub(crate) fn long_term_head_transition_predecessors(
    head: &LongTermMemoryHeadManifest,
) -> Result<Vec<GovernedOwnerRevisionRef>> {
    let mut refs = Vec::new();
    for retained in &head.retained_revision_digests {
        if retained.owner_revision != head.current_revision {
            let r =
                GovernedOwnerRevisionRef::try_new(head.owner_ref.clone(), retained.owner_revision)?;
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
    }
    if let Some(terminal_ref) = &head.terminal_transition_ref {
        if !refs.contains(terminal_ref) {
            refs.push(terminal_ref.clone());
        }
    }
    Ok(refs)
}

pub(super) fn validate_long_term_version_root_delta_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
    scope: (&str, &str),
    max_retained: usize,
    stage: &'static str,
) -> Result<()> {
    let (memory_space_id, factual_owner_id) = scope;
    let material_ns = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let head_ns = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let root_ns = crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let root_key = long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?;

    let after_root: LongTermMemoryVersionScopeManifest = if let Some(tx) = tx_image {
        tx.after_doc::<LongTermMemoryVersionScopeManifest>(root_ns, &root_key, |e| {
            Error::config(stage, format!("long-term scope root decode failed: {e}"))
        })?
        .map(|rc| (*rc).clone())
        .ok_or_else(|| {
            Error::config(
                stage,
                "typed long-term owners require their exact scope root",
            )
        })?
    } else {
        after
            .json
            .get(&(root_ns.to_string(), root_key.clone()))
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "typed long-term owners require their exact scope root",
                )
            })
            .and_then(|value| {
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    Error::config(stage, format!("long-term scope root decode failed: {e}"))
                })
            })?
    };
    bm_core::memory::validate_long_term_scope_manifest_root(
        &after_root,
        memory_space_id,
        factual_owner_id,
    )
    .map_err(|e| Error::config(stage, e.to_string()))?;
    if after_root
        .head_bindings
        .iter()
        .any(|b| b.retained_material_count > max_retained as u64)
    {
        return Err(Error::config(
            stage,
            "scope head binding exceeds retention limit",
        ));
    }

    let before_root: Option<LongTermMemoryVersionScopeManifest> = if let Some(tx) = tx_image {
        tx.before_doc::<LongTermMemoryVersionScopeManifest>(root_ns, &root_key, |e| {
            Error::config(
                stage,
                format!("before long-term scope root decode failed: {e}"),
            )
        })?
        .map(|rc| (*rc).clone())
    } else {
        before
            .json
            .get(&(root_ns.to_string(), root_key))
            .map(|value| {
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    Error::config(
                        stage,
                        format!("before long-term scope root decode failed: {e}"),
                    )
                })
            })
            .transpose()?
    };
    if let Some(prev) = before_root.as_ref() {
        bm_core::memory::validate_long_term_scope_manifest_root(
            prev,
            memory_space_id,
            factual_owner_id,
        )
        .map_err(|e| Error::config(stage, e.to_string()))?;
        if prev.manifest_revision.checked_add(1) != Some(after_root.manifest_revision) {
            return Err(Error::config(
                stage,
                "long-term scope manifest revision must advance by one",
            ));
        }
    } else if after_root.manifest_revision != 1 {
        return Err(Error::config(
            stage,
            "initial long-term scope manifest revision must be one",
        ));
    }

    let before_heads: BTreeMap<_, _> = before_root
        .as_ref()
        .map(|r| {
            r.head_bindings
                .iter()
                .map(|b| (b.owner_ref.clone(), b))
                .collect()
        })
        .unwrap_or_default();
    let after_heads: BTreeMap<_, _> = after_root
        .head_bindings
        .iter()
        .map(|b| (b.owner_ref.clone(), b))
        .collect();

    let mut changed_owners = BTreeSet::new();
    for (owner_ref, b) in &before_heads {
        if after_heads.get(owner_ref) != Some(b) {
            changed_owners.insert(owner_ref.clone());
        }
    }
    for (owner_ref, b) in &after_heads {
        if before_heads.get(owner_ref) != Some(b) {
            changed_owners.insert(owner_ref.clone());
        }
    }
    for key in batch_json_keys(batch, head_ns) {
        for state in [before, after] {
            if let Some(val) = state.json.get(&(head_ns.to_string(), key.clone())) {
                let h: LongTermMemoryHeadManifest =
                    bm_core::compact_runtime::json::from_value_ref(val)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                if h.memory_space_id == memory_space_id && h.factual_owner_id == factual_owner_id {
                    changed_owners.insert(h.owner_ref);
                }
            }
        }
    }
    for key in batch_json_keys(batch, material_ns) {
        for state in [before, after] {
            if let Some(val) = state.json.get(&(material_ns.to_string(), key.clone())) {
                let m: LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value_ref(val)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                if m.memory_space_id == memory_space_id && m.factual_owner_id == factual_owner_id {
                    changed_owners.insert(m.owner_ref);
                }
            }
        }
    }

    let mut batch_revisions = Vec::new();
    for key in batch_json_keys(batch, LONG_TERM_CONTROL_REVISION_NAMESPACE) {
        if let Some(val) = after.json.get(&(
            LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
            key.clone(),
        )) {
            let rev: LongTermMemoryControlRevision =
                bm_core::compact_runtime::json::from_value_ref(val)
                    .map_err(|e| Error::config(stage, e.to_string()))?;
            if rev.memory_space_id == memory_space_id && rev.factual_owner_id == factual_owner_id {
                changed_owners.insert(rev.transition.predecessor.owner_ref.clone());
                if let Some(succ) = rev.transition.successor.as_ref() {
                    changed_owners.insert(succ.owner_ref.clone());
                }
                batch_revisions.push((key, rev));
            }
        }
    }

    let purged_owners: BTreeSet<_> = batch_revisions
        .iter()
        .filter(|(_, rev)| {
            matches!(
                rev.transition.termination,
                GovernedOwnerTermination::Deleted | GovernedOwnerTermination::Forgotten
            )
        })
        .map(|(_, rev)| rev.transition.predecessor.owner_ref.clone())
        .collect();
    let expected_added_tbindings: BTreeSet<_> = batch_revisions
        .iter()
        .filter(|(_, rev)| !purged_owners.contains(&rev.transition.predecessor.owner_ref))
        .map(|(key, rev)| {
            bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
                rev.transition.predecessor.clone(),
                key.clone(),
                rev.content_digest.clone(),
            )
        })
        .collect::<Result<BTreeSet<_>>>()?;
    let before_tset: BTreeSet<_> = before_root
        .as_ref()
        .map(|r| r.transition_bindings.iter().cloned().collect())
        .unwrap_or_default();
    let after_tset: BTreeSet<_> = after_root.transition_bindings.iter().cloned().collect();
    let expected_removed_tbindings: BTreeSet<_> = before_tset
        .iter()
        .filter(|b| purged_owners.contains(&b.predecessor.owner_ref))
        .cloned()
        .collect();
    let actual_added: BTreeSet<_> = after_tset.difference(&before_tset).cloned().collect();
    let actual_removed: BTreeSet<_> = before_tset.difference(&after_tset).cloned().collect();
    if actual_added != expected_added_tbindings || actual_removed != expected_removed_tbindings {
        return Err(Error::config(
            stage,
            "long-term version root transition delta differs from batch control revisions",
        ));
    }

    // Expand changed_owners across any surviving cross-owner transition
    // bindings so connected Supersede components validate together.
    let mut bindings_by_owner: BTreeMap<
        &bm_core::memory::GovernedMemoryOwnerRef,
        Vec<&bm_core::memory::LongTermMemoryVersionTransitionBinding>,
    > = BTreeMap::new();
    for binding in &after_root.transition_bindings {
        bindings_by_owner
            .entry(&binding.predecessor.owner_ref)
            .or_default()
            .push(binding);
    }
    let mut changed_tbindings = Vec::new();
    let mut changed_transitions = Vec::new();
    let mut visited_tbindings = BTreeSet::new();
    let mut worklist: std::collections::VecDeque<bm_core::memory::GovernedMemoryOwnerRef> =
        changed_owners.iter().cloned().collect();
    while let Some(owner_ref) = worklist.pop_front() {
        if !after_heads.contains_key(&owner_ref) {
            continue;
        }
        let Some(owner_bindings) = bindings_by_owner.get(&owner_ref) else {
            continue;
        };
        for &binding in owner_bindings {
            if !visited_tbindings.insert(binding.predecessor.clone()) {
                continue;
            }
            let rev: LongTermMemoryControlRevision = if let Some(tx) = tx_image {
                tx.after_doc::<LongTermMemoryControlRevision>(
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                    &binding.control_revision_physical_key,
                    |e| Error::config(stage, e.to_string()),
                )?
                .map(|rc| (*rc).clone())
                .ok_or_else(|| {
                    Error::config(
                        stage,
                        "changed long-term owner transition control revision missing",
                    )
                })?
            } else {
                let rev_val = after
                    .json
                    .get(&(
                        LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                        binding.control_revision_physical_key.clone(),
                    ))
                    .ok_or_else(|| {
                        Error::config(
                            stage,
                            "changed long-term owner transition control revision missing",
                        )
                    })?;
                bm_core::compact_runtime::json::from_value_ref(rev_val)
                    .map_err(|e| Error::config(stage, e.to_string()))?
            };
            if rev.validate_contract().is_err()
                || rev.memory_space_id != memory_space_id
                || rev.factual_owner_id != factual_owner_id
                || rev.transition.predecessor != binding.predecessor
                || rev.content_digest != binding.control_revision_content_digest
                || scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_CONTROL_REVISION_NAMESPACE,
                    &rev.revision_id,
                )? != binding.control_revision_physical_key
            {
                return Err(Error::config(
                    stage,
                    "changed long-term owner transition binding differs from control revision",
                ));
            }
            if let Some(succ) = rev.transition.successor.as_ref() {
                if changed_owners.insert(succ.owner_ref.clone()) {
                    worklist.push_back(succ.owner_ref.clone());
                }
            }
            changed_tbindings.push(binding.clone());
            changed_transitions.push(rev.transition);
        }
    }

    let mut changed_heads = Vec::new();
    let mut changed_materials = Vec::new();
    let mut after_materials_by_ref = BTreeMap::new();
    let mut before_materials_by_ref = BTreeMap::new();
    for owner_ref in &changed_owners {
        let head_key = long_term_version_head_key(memory_space_id, factual_owner_id, owner_ref)?;
        let before_head: Option<LongTermMemoryHeadManifest> = before
            .json
            .get(&(head_ns.to_string(), head_key.clone()))
            .map(|v| {
                bm_core::compact_runtime::json::from_value_ref(v)
                    .map_err(|e| Error::config(stage, e.to_string()))
            })
            .transpose()?;
        if let Some(bh) = before_head.as_ref() {
            for retained in &bh.retained_revision_digests {
                let mkey = long_term_version_material_key(
                    memory_space_id,
                    factual_owner_id,
                    owner_ref,
                    retained.owner_revision,
                )?;
                if let Some(mv) = before.json.get(&(material_ns.to_string(), mkey)) {
                    let mat: LongTermMemoryVersionMaterial =
                        bm_core::compact_runtime::json::from_value_ref(mv)
                            .map_err(|e| Error::config(stage, e.to_string()))?;
                    before_materials_by_ref.insert(mat.owner_revision_ref(), mat);
                }
            }
        }
        match after_heads.get(owner_ref) {
            Some(expected_binding) => {
                let head_val = after
                    .json
                    .get(&(head_ns.to_string(), head_key))
                    .ok_or_else(|| Error::config(stage, "changed long-term owner head missing"))?;
                let head: LongTermMemoryHeadManifest =
                    bm_core::compact_runtime::json::from_value_ref(head_val)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                if head.retained_revision_digests.len() > max_retained
                    || bm_core::memory::LongTermMemoryVersionHeadBinding::from_head(&head)?
                        != **expected_binding
                {
                    return Err(Error::config(
                        stage,
                        "changed long-term owner head binding drift",
                    ));
                }
                match before_head.as_ref() {
                    None => {
                        if head.manifest_revision != 1
                            || head
                                .retained_revision_digests
                                .first()
                                .map(|r| r.owner_revision)
                                != Some(1)
                        {
                            return Err(Error::config(
                                stage,
                                "new long-term owner head must start at revision one",
                            ));
                        }
                    }
                    Some(bh) if bh != &head => {
                        if bh.manifest_revision.checked_add(1) != Some(head.manifest_revision) {
                            return Err(Error::config(
                                stage,
                                "changed long-term owner head manifest revision must advance by one",
                            ));
                        }
                    }
                    Some(_) => {}
                }
                let mut retained_revs = BTreeSet::new();
                for retained in &head.retained_revision_digests {
                    retained_revs.insert(retained.owner_revision);
                    let mkey = long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        owner_ref,
                        retained.owner_revision,
                    )?;
                    let mv = after
                        .json
                        .get(&(material_ns.to_string(), mkey))
                        .ok_or_else(|| {
                            Error::config(stage, "retained long-term material missing in after")
                        })?;
                    let mat: LongTermMemoryVersionMaterial =
                        bm_core::compact_runtime::json::from_value_ref(mv)
                            .map_err(|e| Error::config(stage, e.to_string()))?;
                    if !mat.validate_contract().accepted
                        || mat.content_digest != retained.content_digest
                        || mat
                            .governed_content
                            .control_barrier_scope_revision
                            .is_some_and(|r| r == 0 || r > after_root.manifest_revision)
                    {
                        return Err(Error::config(
                            stage,
                            "changed long-term material contract or barrier drift",
                        ));
                    }
                    after_materials_by_ref.insert(mat.owner_revision_ref(), mat.clone());
                    changed_materials.push(mat);
                }
                changed_heads.push(head);
                if let Some(bh) = before_head.as_ref() {
                    for old_ret in &bh.retained_revision_digests {
                        if !retained_revs.contains(&old_ret.owner_revision) {
                            let old_mkey = long_term_version_material_key(
                                memory_space_id,
                                factual_owner_id,
                                owner_ref,
                                old_ret.owner_revision,
                            )?;
                            if after
                                .json
                                .contains_key(&(material_ns.to_string(), old_mkey))
                            {
                                return Err(Error::config(
                                    stage,
                                    "evicted long-term material remained in after state",
                                ));
                            }
                        }
                    }
                }
            }
            None => {
                if !purged_owners.contains(owner_ref) {
                    return Err(Error::config(
                        stage,
                        "long-term owner removed from scope without purge control revision",
                    ));
                }
                if after.json.contains_key(&(head_ns.to_string(), head_key)) {
                    return Err(Error::config(
                        stage,
                        "purged long-term owner head remained in after state",
                    ));
                }
                if let Some(bh) = before_head.as_ref() {
                    for old_ret in &bh.retained_revision_digests {
                        let old_mkey = long_term_version_material_key(
                            memory_space_id,
                            factual_owner_id,
                            owner_ref,
                            old_ret.owner_revision,
                        )?;
                        if after
                            .json
                            .contains_key(&(material_ns.to_string(), old_mkey))
                        {
                            return Err(Error::config(
                                stage,
                                "purged long-term owner material remained in after state",
                            ));
                        }
                        if let Some(old_mat) =
                            before_materials_by_ref.get(&GovernedOwnerRevisionRef::try_new(
                                owner_ref.clone(),
                                old_ret.owner_revision,
                            )?)
                        {
                            if let Some(pred) = old_mat.origin.predecessor.as_ref() {
                                if pred.owner_ref != *owner_ref
                                    && !purged_owners.contains(&pred.owner_ref)
                                {
                                    return Err(Error::config(
                                        stage,
                                        "purging supersede successor would orphan predecessor owner",
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut component_builder = bm_core::memory::LongTermMemoryVersionScopeBuilder::new(
        memory_space_id,
        factual_owner_id,
        after_root.manifest_revision,
        max_retained,
    )
    .map_err(|e| Error::config(stage, e.to_string()))?;
    component_builder
        .observe_component(
            &changed_heads,
            &changed_materials,
            &changed_transitions,
            &changed_tbindings,
        )
        .map_err(|e| Error::config(stage, e.to_string()))?;

    for (_, rev) in &batch_revisions {
        let pred_mat = before_materials_by_ref
            .get(&rev.transition.predecessor)
            .or_else(|| after_materials_by_ref.get(&rev.transition.predecessor))
            .ok_or_else(|| {
                Error::config(stage, "control transition predecessor material missing")
            })?;
        let succ_mat = rev
            .transition
            .successor
            .as_ref()
            .map(|succ_ref| {
                after_materials_by_ref.get(succ_ref).ok_or_else(|| {
                    Error::config(stage, "control transition successor material missing")
                })
            })
            .transpose()?;
        if !rev
            .transition
            .validate_contract(pred_mat, succ_mat)
            .accepted
        {
            return Err(Error::config(
                stage,
                "control transition contract validation failed in delta root check",
            ));
        }
    }
    Ok(())
}
