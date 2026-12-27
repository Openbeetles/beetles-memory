//! Single-receipt verification, post-image validation, and private archive restore
//! for `source_dependents` over `MemoryStorage`.

use std::collections::BTreeSet;

use bm_core::memory::{
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemoryControlRevision,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationReceipt, ProceduralMethodSourceDependentV1,
    ProceduralProducerBindingV1, ProceduralProducerHeadV1, ProceduralProducerSourceAuthorityV1,
    ProceduralSourceDependentsRootV1 as Root, ProceduralSourcePostImageV1 as Image,
    LONG_TERM_CONTROL_REVISION_NAMESPACE as CONTROL, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceRevisionMaterialV4,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::{
    LONG_TERM_VERSION_MATERIAL_NAMESPACE as LT_MATERIAL,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE as LT_SCOPE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{IdempotencySpec, Mutation, Precondition};

use super::control_cascades::BoundedSnapshotReader;
use super::source_dependents::{
    is_source_dependent_relevant_namespace, method_edges, method_head_address, owner_identity,
    parse, repair, source_image, STAGE,
};
use super::{
    build_json_overlay, encode, overlay_get, overlay_list_namespace,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_PRODUCER_BINDING_NAMESPACE as PRODUCER, PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE as ROOT,
};

fn verify_method_dependent(
    edge: &ProceduralMethodSourceDependentV1,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    let (ns, key) = method_head_address(edge)?;
    let head: AgentToolExperienceOwnerHeadV3 = parse(&read(&ns, &key)?.ok_or_else(repair)?)?;
    if !head.validate_contract().accepted
        || head.memory_space_id != edge.scope.memory_space_id
        || head.owning_scope.mounted_subject_id() != edge.scope.mounted_subject_id
        || head.owner_ref != edge.owner_revision.owner_ref
    {
        return Err(repair());
    }
    let retained = head
        .retained_revisions
        .iter()
        .find(|reference| {
            reference.owner_revision == edge.owner_revision.owner_revision
                && reference.content_digest == edge.content_digest
        })
        .ok_or_else(repair)?;
    if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
        return Ok(());
    }
    let material: AgentToolExperienceRevisionMaterialV4 = parse(
        &read(
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            &retained.material_key,
        )?
        .ok_or_else(repair)?,
    )?;
    if material.content_digest != edge.content_digest
        || material.owner_revision_ref() != edge.owner_revision
        || !method_edges(&material)?.iter().any(|actual| actual == edge)
    {
        return Err(repair());
    }
    Ok(())
}

fn validate_single_receipt_operation(
    receipt: &MemoryMutationReceipt,
    operation: &MemoryMutationOperationIdentity,
    transaction_id: &str,
) -> Result<()> {
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    if receipt.identity != *operation || receipt.transaction_id != transaction_id {
        return Err(repair());
    }
    Ok(())
}

fn validate_producer_single_receipt(
    producer: &ProceduralProducerBindingV1,
    receipt: &MemoryMutationReceipt,
) -> Result<()> {
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    if receipt.identity != producer.operation_identity
        || receipt.intent_digest != producer.control_intent_digest()?
        || receipt.effect != MemoryMutationEffect::Changed
        || receipt.committed_at_unix_secs != producer.updated_at
    {
        return Err(repair());
    }
    Ok(())
}

fn verify_root_dependents(
    root: &Root,
    read: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    for edge in &root.method_dependents {
        verify_method_dependent(edge, &mut *read)?;
    }
    for dependent in &root.dependents {
        let head: ProceduralProducerHeadV1 =
            parse(&read(HEAD, &dependent.binding_key)?.ok_or_else(repair)?)?;
        if !head.validate_contract()
            || head.scope != dependent.scope
            || head.binding_key != dependent.binding_key
        {
            return Err(repair());
        }
        let mut materials = Vec::new();
        for reference in &head.retained_revisions {
            let producer: ProceduralProducerBindingV1 =
                parse(&read(PRODUCER, &reference.material_key())?.ok_or_else(repair)?)?;
            if producer.revision_ref()? != *reference
                || !matches!(
                    &producer.spec.source_authority,
                    ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision }
                        if source_revision.owner_ref == root.owner_ref
                )
            {
                return Err(repair());
            }
            let receipt: MemoryMutationReceipt = parse(
                &read(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &producer.operation_identity.storage_key(),
                )?
                .ok_or_else(repair)?,
            )?;
            validate_producer_single_receipt(&producer, &receipt)?;
            materials.push(producer);
        }
        if !head.validates_materials(&materials) {
            return Err(repair());
        }
    }
    Ok(())
}

fn root_in(
    read: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
    space: &str,
    owner: &GovernedMemoryOwnerRef,
) -> Result<Root> {
    let key = Root::key(space, owner)?;
    let root: Root = parse(&read(ROOT, &key)?.ok_or_else(repair)?)?;
    root.validate()?;
    if root.physical_key != key || root.memory_space_id != space || root.owner_ref != *owner {
        return Err(repair());
    }
    Ok(root)
}

#[allow(dead_code)]
pub(crate) fn read_verified_source_dependents_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
    owner: &GovernedMemoryOwnerRef,
    capacity: StoreCapacityBudget,
) -> Result<(Option<Root>, Vec<Precondition>)> {
    let mut reader = BoundedSnapshotReader::new(snap, &[], capacity, repair);
    let root: Option<Root> = reader
        .before(ROOT, &Root::key(space, owner)?)?
        .as_ref()
        .map(parse)
        .transpose()?;
    let current = source_image(space, owner, |ns, k| reader.before(ns, k))?;
    match &root {
        None if current.is_some() => return Err(repair()),
        Some(root) => {
            root.validate()?;
            if root.memory_space_id != space
                || root.owner_ref != *owner
                || root.current != current.unwrap_or(Image::Deleted)
            {
                return Err(repair());
            }
            if let Some(operation) = &root.last_change.operation {
                let receipt: MemoryMutationReceipt = parse(
                    &reader
                        .before(MEMORY_MUTATION_RECEIPT_NAMESPACE, &operation.storage_key())?
                        .ok_or_else(repair)?,
                )?;
                validate_single_receipt_operation(
                    &receipt,
                    operation,
                    &root.last_change.transaction_id,
                )?;
            }
        }
        None => {}
    }
    Ok((root, reader.observed_preconditions()))
}

fn verify_source_row_with_reader(
    namespace: &str,
    key: &str,
    value: &Value,
    require_owner: bool,
    read: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    if require_owner {
        if let Some((space, owner)) = owner_identity(namespace, value)? {
            root_in(read, &space, &owner)?;
        }
    }
    match namespace {
        ROOT => {
            let root: Root = parse(value)?;
            root.validate()?;
            if root.physical_key != key
                || root.current
                    != source_image(&root.memory_space_id, &root.owner_ref, &mut *read)?
                        .unwrap_or(Image::Deleted)
            {
                return Err(repair());
            }
            if let Some(operation) = &root.last_change.operation {
                let receipt: MemoryMutationReceipt = parse(
                    &read(MEMORY_MUTATION_RECEIPT_NAMESPACE, &operation.storage_key())?
                        .ok_or_else(repair)?,
                )?;
                validate_single_receipt_operation(
                    &receipt,
                    operation,
                    &root.last_change.transaction_id,
                )?;
            }
            if require_owner {
                verify_root_dependents(&root, read)?;
            }
        }
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            let material: AgentToolExperienceRevisionMaterialV4 = parse(value)?;
            for edge in method_edges(&material)? {
                let root = root_in(
                    read,
                    &edge.scope.memory_space_id,
                    &edge.source_revision.owner_ref,
                )?;
                if !root.method_dependents.iter().any(|existing| {
                    existing.same_identity(&edge)
                        && existing.owner_revision.owner_revision
                            <= edge.owner_revision.owner_revision
                }) {
                    return Err(repair());
                }
            }
        }
        PRODUCER => {
            let producer: ProceduralProducerBindingV1 = parse(value)?;
            if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
                &producer.spec.source_authority
            {
                let root = root_in(
                    read,
                    &producer.spec.scope.memory_space_id,
                    &source_revision.owner_ref,
                )?;
                let binding_key = producer.spec.binding_key()?;
                if !root.dependents.iter().any(|item| {
                    item.binding_key == binding_key && item.scope == producer.spec.scope
                }) {
                    return Err(repair());
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn verify_source_row_in_snapshot(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    key: &str,
    value: &Value,
    require_owner: bool,
) -> Result<()> {
    verify_source_row_with_reader(namespace, key, value, require_owner, &mut |ns, k| {
        snap.get_json(ns, k)
    })
}

fn collect_affected_sources_from_row(
    namespace: &str,
    value: &Value,
    affected_roots: &mut BTreeSet<(String, GovernedMemoryOwnerRef)>,
    lt_scope_spaces: &mut BTreeSet<String>,
) -> Result<()> {
    if let Some((space, owner)) = owner_identity(namespace, value)? {
        affected_roots.insert((space, owner));
        return Ok(());
    }
    match namespace {
        LT_MATERIAL => {
            let material: LongTermMemoryVersionMaterial = parse(value)?;
            affected_roots.insert((material.memory_space_id, material.owner_ref));
        }
        CONTROL => {
            let control: LongTermMemoryControlRevision = parse(value)?;
            affected_roots.insert((
                control.memory_space_id,
                control.transition.predecessor.owner_ref,
            ));
        }
        LT_SCOPE => {
            let scope_manifest: LongTermMemoryVersionScopeManifest = parse(value)?;
            lt_scope_spaces.insert(scope_manifest.memory_space_id);
        }
        PRODUCER => {
            let producer: ProceduralProducerBindingV1 = parse(value)?;
            if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
                &producer.spec.source_authority
            {
                affected_roots.insert((
                    producer.spec.scope.memory_space_id,
                    source_revision.owner_ref.clone(),
                ));
            }
        }
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            let material: AgentToolExperienceRevisionMaterialV4 = parse(value)?;
            for edge in method_edges(&material)? {
                affected_roots.insert((edge.scope.memory_space_id, edge.source_revision.owner_ref));
            }
        }
        _ => {}
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn validate_source_dependents_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    mutations: &[Mutation],
    idempotency: Option<&IdempotencySpec>,
) -> Result<()> {
    let mut overlay = build_json_overlay(mutations);
    if let Some(idem) = idempotency {
        overlay.insert(
            (
                MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
                idem.receipt_storage_key.clone(),
            ),
            Some(encode(&idem.receipt, STAGE)?),
        );
    }
    let mut affected_roots = BTreeSet::new();
    let mut lt_scope_spaces = BTreeSet::new();
    let mut verify_all_roots = false;
    for ((namespace, key), entry) in &overlay {
        if is_source_dependent_relevant_namespace(namespace) {
            if entry.is_none() && namespace == ROOT {
                return Err(repair());
            }
            if let Some(old_value) = snap.get_json(namespace, key)? {
                collect_affected_sources_from_row(
                    namespace,
                    &old_value,
                    &mut affected_roots,
                    &mut lt_scope_spaces,
                )?;
            }
            if let Some(value) = entry {
                verify_source_row_with_reader(namespace, key, value, true, &mut |ns, k| {
                    overlay_get(snap, &overlay, ns, k)
                })?;
                collect_affected_sources_from_row(
                    namespace,
                    value,
                    &mut affected_roots,
                    &mut lt_scope_spaces,
                )?;
            }
        } else if matches!(
            namespace.as_str(),
            HEAD | AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE | MEMORY_MUTATION_RECEIPT_NAMESPACE
        ) {
            let old_value = snap.get_json(namespace, key)?;
            if old_value.is_some() && old_value != *entry {
                verify_all_roots = true;
            }
        }
    }
    if verify_all_roots {
        let roots = overlay_list_namespace(snap, &overlay, ROOT)?;
        for (space, owner) in &affected_roots {
            let root_key = Root::key(space, owner)?;
            if !roots.contains_key(&root_key) {
                return Err(repair());
            }
        }
        for (root_key, root_val) in &roots {
            verify_source_row_with_reader(ROOT, root_key, root_val, true, &mut |ns, k| {
                overlay_get(snap, &overlay, ns, k)
            })?;
        }
        return Ok(());
    }
    for (space, owner) in affected_roots {
        let root_key = Root::key(&space, &owner)?;
        let root_val = overlay_get(snap, &overlay, ROOT, &root_key)?.ok_or_else(repair)?;
        verify_source_row_with_reader(ROOT, &root_key, &root_val, true, &mut |ns, k| {
            overlay_get(snap, &overlay, ns, k)
        })?;
    }
    if !lt_scope_spaces.is_empty() {
        for (root_key, root_val) in overlay_list_namespace(snap, &overlay, ROOT)? {
            let root: Root = parse(&root_val)?;
            if root.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                && lt_scope_spaces.contains(&root.memory_space_id)
            {
                verify_source_row_with_reader(ROOT, &root_key, &root_val, true, &mut |ns, k| {
                    overlay_get(snap, &overlay, ns, k)
                })?;
            }
        }
    }
    Ok(())
}

/// Builds a reverse root for an unpublished private archive destination from the
/// independently validated source image.
#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
#[allow(dead_code)]
pub(crate) fn private_restore_root_in_snapshot(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    value: &Value,
    expected_space: &str,
    transaction_id: &str,
) -> Result<Root> {
    let (space, owner) = owner_identity(namespace, value)?.ok_or_else(repair)?;
    if space != expected_space {
        return Err(repair());
    }
    let image = source_image(&space, &owner, |ns, k| snap.get_json(ns, k))?.ok_or_else(repair)?;
    if let Image::Terminated {
        revision,
        content_digest,
        ..
    } = &image
    {
        let predecessor = Image::Present {
            revision: revision.clone(),
            content_digest: content_digest.clone(),
        };
        return Root::create(space, owner, predecessor, transaction_id.into(), None)?.advance(
            image,
            transaction_id.into(),
            None,
        );
    }
    Root::create(space, owner, image, transaction_id.into(), None)
}
