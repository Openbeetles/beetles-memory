use std::collections::{BTreeMap, BTreeSet};

use super::builder::memory_graph_backlink_key;
use super::{
    memory_graph_scope_manifest_key, scoped_memory_graph_storage_key, MemoryGraphDependencyRef,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphPostImageClosure,
    MemoryGraphScopeManifest, MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE,
};
use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};
use crate::memory::governed_post_image::GovernedDocumentImage;
use crate::memory::long_term_version::LongTermMemoryVersionMaterialImage;
use crate::memory::{GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef};

pub(super) fn append_graph_owner_bindings(
    owner_ref: GovernedMemoryOwnerRef,
    owner_revision: u64,
    visible: bool,
    memberships_by_owner: &BTreeMap<GovernedMemoryOwnerRef, Vec<&MemoryGraphNodeMembership>>,
    owner_refs: &mut BTreeSet<GovernedMemoryOwnerRef>,
    owner_bindings: &mut Vec<MemoryGraphOwnerBinding>,
    failures: &mut Vec<String>,
) {
    let Some(memberships) = memberships_by_owner.get(&owner_ref) else {
        return;
    };
    if !owner_refs.insert(owner_ref.clone()) {
        failures.push("memory_graph_owner_duplicate".to_string());
    }
    for membership in memberships {
        if membership.owner_revision != owner_revision {
            failures.push("memory_graph_owner_revision_drift".to_string());
        }
        owner_bindings.push(MemoryGraphOwnerBinding {
            node_id: membership.node_id.clone(),
            owner_ref: owner_ref.clone(),
            owner_revision,
            visible,
        });
    }
}

pub(super) fn memory_graph_before_image(
    closure: &MemoryGraphPostImageClosure,
) -> MemoryGraphPostImageClosure {
    let before_owner_refs = closure
        .node_memberships
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|membership| &membership.owner_ref)
        .collect_btree_set();
    MemoryGraphPostImageClosure {
        memory_space_id: closure.memory_space_id.clone(),
        long_term_owner_id: closure.long_term_owner_id.clone(),
        mounted_subject_id: closure.mounted_subject_id.clone(),
        allow_missing_before_owners: false,
        validate_transition_successors: false,
        long_term_owners: closure
            .long_term_owners
            .iter()
            .filter(|image| {
                image
                    .before
                    .as_ref()
                    .is_some_and(|owner| before_owner_refs.contains(&owner.owner_ref))
            })
            .map(long_term_graph_before_image)
            .collect(),
        evidence_document_owners: closure
            .evidence_document_owners
            .iter()
            .filter(|image| {
                image.before.as_ref().is_some_and(|owner| {
                    before_owner_refs.contains(&GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        owner.document_id.clone(),
                    ))
                })
            })
            .map(graph_before_image)
            .collect(),
        untouched_evidence_owners: closure
            .untouched_evidence_owners
            .iter()
            .filter(|owner| before_owner_refs.contains(&owner.owner_ref))
            .cloned()
            .collect(),
        manifest: graph_before_image(&closure.manifest),
        revision: graph_before_image(&closure.revision),
        node_memberships: graph_before_images(&closure.node_memberships),
        edge_memberships: graph_before_images(&closure.edge_memberships),
        backlink_memberships: graph_before_images(&closure.backlink_memberships),
        indexes: graph_before_images(&closure.indexes),
        nodes: graph_before_images(&closure.nodes),
        edges: graph_before_images(&closure.edges),
        backlinks: graph_before_images(&closure.backlinks),
    }
}

pub(super) fn graph_missing_before_owner_ids(
    closure: &MemoryGraphPostImageClosure,
) -> BTreeSet<GovernedMemoryOwnerRef> {
    let mut available_owner_refs = closure
        .long_term_owners
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|owner| owner.owner_ref.clone())
        .collect_btree_set();
    available_owner_refs.extend(
        closure
            .evidence_document_owners
            .iter()
            .filter_map(|image| image.before.as_ref())
            .map(|owner| {
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id.clone(),
                )
            }),
    );
    available_owner_refs.extend(
        closure
            .untouched_evidence_owners
            .iter()
            .map(|owner| owner.owner_ref.clone()),
    );
    closure
        .node_memberships
        .iter()
        .filter_map(|image| {
            let before = image.before.as_ref()?;
            (!available_owner_refs.contains(&before.owner_ref) && image.after.is_none())
                .then(|| before.owner_ref.clone())
        })
        .collect()
}

fn graph_before_image<T: Clone>(image: &GovernedDocumentImage<T>) -> GovernedDocumentImage<T> {
    GovernedDocumentImage {
        physical_key: image.physical_key.clone(),
        before: None,
        after: image.before.clone(),
    }
}

fn long_term_graph_before_image(
    image: &LongTermMemoryVersionMaterialImage,
) -> LongTermMemoryVersionMaterialImage {
    LongTermMemoryVersionMaterialImage {
        before_physical_key: None,
        before: None,
        after_physical_key: image.before_physical_key.clone(),
        after: image.before.clone(),
    }
}

pub(super) fn graph_before_images<T: Clone>(
    images: &[GovernedDocumentImage<T>],
) -> Vec<GovernedDocumentImage<T>> {
    images
        .iter()
        .filter(|image| image.before.is_some())
        .map(graph_before_image)
        .collect()
}

pub(super) fn validate_memory_graph_deleted_post_image(
    closure: &MemoryGraphPostImageClosure,
    failures: &mut Vec<String>,
) {
    let memory_space_id = closure.memory_space_id.trim();
    let mounted_subject_id = closure.mounted_subject_id.trim();
    let Some(manifest) = closure.manifest.before.as_ref() else {
        failures.push("memory_graph_manifest_delete_physical_key_drift".to_string());
        return;
    };
    if closure.manifest.physical_key
        != memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
    {
        failures.push("memory_graph_manifest_delete_physical_key_drift".to_string());
    }
    let all_deleted = closure.revision.after.is_none()
        && closure
            .node_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure
            .edge_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure
            .backlink_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure.indexes.iter().all(|image| image.after.is_none())
        && closure.nodes.iter().all(|image| image.after.is_none())
        && closure.edges.iter().all(|image| image.after.is_none())
        && closure.backlinks.iter().all(|image| image.after.is_none());
    if !all_deleted {
        failures.push("memory_graph_delete_exact_closure_drift".to_string());
    }
    if closure
        .revision
        .before
        .as_ref()
        .is_none_or(|revision| closure.revision.physical_key != revision.revision_key)
    {
        failures.push("memory_graph_revision_physical_key_drift".to_string());
    }
    let exact_dependency_sets = deleted_dependency_keys(&closure.node_memberships)
        == dependency_storage_keys(&manifest.node_memberships)
        && deleted_keys_are_unique(&closure.node_memberships)
        && deleted_dependency_keys(&closure.edge_memberships)
            == dependency_storage_keys(&manifest.edge_memberships)
        && deleted_keys_are_unique(&closure.edge_memberships)
        && deleted_dependency_keys(&closure.backlink_memberships)
            == dependency_storage_keys(&manifest.backlink_memberships)
        && deleted_keys_are_unique(&closure.backlink_memberships)
        && deleted_dependency_keys(&closure.indexes)
            == dependency_storage_keys(&manifest.recall_indexes)
        && deleted_keys_are_unique(&closure.indexes)
        && closure.revision.physical_key == manifest.revision.storage_key;
    let exact_document_sets = deleted_dependency_keys(&closure.nodes)
        == deleted_document_keys(&closure.node_memberships, |value| {
            value.document_key.as_str()
        })
        && deleted_keys_are_unique(&closure.nodes)
        && deleted_dependency_keys(&closure.edges)
            == deleted_document_keys(&closure.edge_memberships, |value| {
                value.document_key.as_str()
            })
        && deleted_keys_are_unique(&closure.edges)
        && deleted_dependency_keys(&closure.backlinks)
            == deleted_document_keys(&closure.backlink_memberships, |value| {
                value.document_key.as_str()
            })
        && deleted_keys_are_unique(&closure.backlinks);
    if !exact_dependency_sets || !exact_document_sets {
        failures.push("memory_graph_delete_exact_closure_drift".to_string());
    }
    validate_deleted_graph_typed_keys(
        &closure.node_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_node_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.edge_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_edge_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.backlink_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_backlink_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.indexes,
        |value| value.index_key.as_str(),
        "memory_graph_index_physical_key_drift",
        failures,
    );
    for image in &closure.nodes {
        if image.before.as_ref().is_none_or(|node| {
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("node:{}", node.node_id),
                )
        }) {
            failures.push("memory_graph_node_document_physical_key_drift".to_string());
        }
    }
    for image in &closure.edges {
        if image.before.as_ref().is_none_or(|edge| {
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("edge:{}", edge.edge_id),
                )
        }) {
            failures.push("memory_graph_edge_document_physical_key_drift".to_string());
        }
    }
    for image in &closure.backlinks {
        if image.before.as_ref().is_none_or(|backlink| {
            let logical_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("backlink:{logical_key}"),
                )
        }) {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
        }
    }
}

fn dependency_storage_keys(dependencies: &[MemoryGraphDependencyRef]) -> BTreeSet<String> {
    dependencies
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect()
}

fn deleted_dependency_keys<T>(images: &[GovernedDocumentImage<T>]) -> BTreeSet<String> {
    images
        .iter()
        .map(|image| image.physical_key.clone())
        .collect()
}

fn deleted_keys_are_unique<T>(images: &[GovernedDocumentImage<T>]) -> bool {
    deleted_dependency_keys(images).len() == images.len()
}

fn deleted_document_keys<T>(
    images: &[GovernedDocumentImage<T>],
    document_key: impl Fn(&T) -> &str,
) -> BTreeSet<String> {
    images
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|value| document_key(value).to_string())
        .collect()
}

fn validate_deleted_graph_typed_keys<T>(
    images: &[GovernedDocumentImage<T>],
    physical_key: impl Fn(&T) -> &str,
    failure: &str,
    failures: &mut Vec<String>,
) {
    for image in images {
        if image
            .before
            .as_ref()
            .is_none_or(|value| image.physical_key != physical_key(value))
        {
            failures.push(failure.to_string());
        }
    }
}

pub(super) fn collect_graph_post_image_docs<T: Clone>(
    images: &[GovernedDocumentImage<T>],
    logical_id: impl Fn(&T) -> &str,
    duplicate_failure: &str,
    failures: &mut Vec<String>,
) -> Vec<T> {
    let mut seen = BTreeSet::new();
    let mut values = Vec::new();
    for image in images {
        let Some(value) = image.after.as_ref() else {
            continue;
        };
        if !seen.insert(logical_id(value).to_string()) {
            failures.push(duplicate_failure.to_string());
        }
        values.push(value.clone());
    }
    values
}

pub(super) fn validate_graph_typed_images<T: Clone + PartialEq>(
    images: &[GovernedDocumentImage<T>],
    expected: &[T],
    physical_key: impl Fn(&T) -> &str,
    physical_key_failure: &str,
    closure_failure: &str,
    failures: &mut Vec<String>,
) {
    let actual = images
        .iter()
        .filter_map(|image| image.after.clone())
        .collect::<Vec<_>>();
    if actual != expected {
        failures.push(closure_failure.to_string());
    }
    for image in images {
        let value = image.after.as_ref().or(image.before.as_ref());
        if value.is_some_and(|value| image.physical_key != physical_key(value)) {
            failures.push(physical_key_failure.to_string());
        }
    }
}

pub(super) fn validate_graph_document_keys<T>(
    images: &[GovernedDocumentImage<T>],
    logical_id: impl Fn(&T) -> &str,
    expected_keys: &BTreeMap<&str, &str>,
    canonical_physical_key: impl Fn(&T) -> String,
    failure: &str,
    failures: &mut Vec<String>,
) {
    for image in images {
        let Some(value) = image.after.as_ref().or(image.before.as_ref()) else {
            failures.push(failure.to_string());
            continue;
        };
        let after_membership_drift = image.after.as_ref().is_some()
            && expected_keys.get(logical_id(value)).copied() != Some(image.physical_key.as_str());
        if image.physical_key != canonical_physical_key(value) || after_membership_drift {
            failures.push(failure.to_string());
        }
    }
}

fn validate_graph_effect_keys<T>(
    images: &[GovernedDocumentImage<T>],
    expected_keys: &BTreeSet<String>,
    failure: &str,
    failures: &mut Vec<String>,
) {
    if images
        .iter()
        .map(|image| image.physical_key.clone())
        .collect_btree_set()
        != *expected_keys
    {
        failures.push(failure.to_string());
    }
}

pub(super) fn validate_graph_effect_closure(
    closure: &MemoryGraphPostImageClosure,
    manifest: &MemoryGraphScopeManifest,
    failures: &mut Vec<String>,
) {
    let mut expected_node_membership_effects = dependency_storage_keys(&manifest.node_memberships);
    let mut expected_edge_membership_effects = dependency_storage_keys(&manifest.edge_memberships);
    let mut expected_backlink_membership_effects =
        dependency_storage_keys(&manifest.backlink_memberships);
    let mut expected_index_effects = dependency_storage_keys(&manifest.recall_indexes);
    if let Some(before_manifest) = closure.manifest.before.as_ref() {
        expected_node_membership_effects
            .extend(dependency_storage_keys(&before_manifest.node_memberships));
        expected_edge_membership_effects
            .extend(dependency_storage_keys(&before_manifest.edge_memberships));
        expected_backlink_membership_effects.extend(dependency_storage_keys(
            &before_manifest.backlink_memberships,
        ));
        expected_index_effects.extend(dependency_storage_keys(&before_manifest.recall_indexes));
    }
    validate_graph_effect_keys(
        &closure.node_memberships,
        &expected_node_membership_effects,
        "memory_graph_node_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.edge_memberships,
        &expected_edge_membership_effects,
        "memory_graph_edge_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.backlink_memberships,
        &expected_backlink_membership_effects,
        "memory_graph_backlink_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.indexes,
        &expected_index_effects,
        "memory_graph_index_effect_closure_drift",
        failures,
    );

    let expected_node_document_effects =
        graph_document_effect_keys(&closure.node_memberships, |value| {
            value.document_key.as_str()
        });
    let expected_edge_document_effects =
        graph_document_effect_keys(&closure.edge_memberships, |value| {
            value.document_key.as_str()
        });
    let expected_backlink_document_effects =
        graph_document_effect_keys(&closure.backlink_memberships, |value| {
            value.document_key.as_str()
        });
    validate_graph_effect_keys(
        &closure.nodes,
        &expected_node_document_effects,
        "memory_graph_node_document_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.edges,
        &expected_edge_document_effects,
        "memory_graph_edge_document_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.backlinks,
        &expected_backlink_document_effects,
        "memory_graph_backlink_document_effect_closure_drift",
        failures,
    );
}

pub(super) fn graph_document_effect_keys<T>(
    images: &[GovernedDocumentImage<T>],
    document_key: impl Fn(&T) -> &str,
) -> BTreeSet<String> {
    images
        .iter()
        .flat_map(|image| image.before.iter().chain(image.after.iter()))
        .map(|value| document_key(value).to_string())
        .collect()
}
