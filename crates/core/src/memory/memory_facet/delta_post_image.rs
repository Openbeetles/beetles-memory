use super::*;

/// Delta post-image validator for incremental facet transactions (`O(changed_owners)`).
/// Full snapshot / archive imports and transcript withdrawals must continue using
/// `validate_memory_facet_post_image_with_owners`.
pub fn validate_memory_facet_delta_post_image(
    closure: &MemoryFacetPostImageClosure,
    observed: MemoryFacetOwnerObservations,
) -> GovernedPostImageValidation {
    let memory_space_id = closure.memory_space_id.trim();
    let subject_id = closure.mounted_subject_id.trim();
    let MemoryFacetOwnerObservations {
        owners,
        mut failures,
    } = observed;
    if validate_memory_facet_scope(memory_space_id, subject_id).is_err() {
        failures.push("memory_facet_post_image_scope_invalid".to_string());
        return GovernedPostImageValidation::from_failures(failures);
    }

    let expected_manifest_key = memory_facet_manifest_key(memory_space_id, subject_id);
    if expected_manifest_key.as_ref().is_err()
        || expected_manifest_key
            .as_ref()
            .is_ok_and(|key| key != &closure.manifest.physical_key)
    {
        failures.push("memory_facet_manifest_physical_key_drift".to_string());
    }
    if closure.manifest.before != closure.manifest.after
        && !revision_is_exact_successor(
            closure
                .manifest
                .before
                .as_ref()
                .map(|manifest| manifest.revision),
            closure
                .manifest
                .after
                .as_ref()
                .map(|manifest| manifest.revision),
        )
    {
        failures.push("memory_facet_manifest_revision_successor_drift".to_string());
    }
    if let Some(before_manifest) = closure.manifest.before.as_ref() {
        if validate_memory_facet_manifest_doc(before_manifest, memory_space_id, subject_id).is_err()
        {
            failures.push("memory_facet_manifest_scope_or_schema_drift".to_string());
        }
    }

    let mut touched_owner_refs: BTreeSet<GovernedMemoryOwnerRef> = owners.keys().cloned().collect();
    let mut after_facet_owners = BTreeMap::new();
    let mut touched_before_posting_keys = BTreeSet::new();

    for image in &closure.facet_owners {
        let owner_ref = image
            .after
            .as_ref()
            .or(image.before.as_ref())
            .map(|owner| &owner.owner_ref);
        let expected_key = owner_ref
            .ok_or(MemoryFacetValidationError::OwnerScopeMismatch)
            .and_then(|owner_ref| {
                scoped_memory_facet_owner_storage_key(memory_space_id, subject_id, owner_ref)
            });
        if expected_key.as_ref().is_err()
            || expected_key
                .as_ref()
                .is_ok_and(|key| key != &image.physical_key)
        {
            failures.push("memory_facet_owner_doc_physical_key_drift".to_string());
        }
        if image.before != image.after
            && !revision_is_exact_successor(
                image
                    .before
                    .as_ref()
                    .map(|owner| owner.facet_index_revision),
                image.after.as_ref().map(|owner| owner.facet_index_revision),
            )
        {
            failures.push("memory_facet_index_revision_successor_drift".to_string());
        }
        if let Some(before_doc) = image.before.as_ref() {
            touched_owner_refs.insert(before_doc.owner_ref.clone());
            if before_doc.privacy.projection_content_allowed() {
                match before_doc.posting_keys_for_subject(subject_id) {
                    Ok(keys) => touched_before_posting_keys.extend(keys),
                    Err(_) => {
                        failures.push("memory_facet_owner_posting_derivation_failed".to_string())
                    }
                }
            }
        }
        let Some(facet_owner) = image.after.as_ref() else {
            continue;
        };
        touched_owner_refs.insert(facet_owner.owner_ref.clone());
        if facet_owner.schema_version != MEMORY_FACET_SCHEMA_VERSION
            || facet_owner.memory_space_id != memory_space_id
            || !facet_owner.owner_ref.is_valid()
            || !facet_owner
                .subject_ids
                .iter()
                .any(|mounted| mounted == subject_id)
            || facet_owner.status != MemoryFacetStatus::Active
        {
            failures.push("memory_facet_owner_doc_scope_or_status_drift".to_string());
        }
        match owners.get(&facet_owner.owner_ref) {
            Some(owner)
                if owner.owner_revision == facet_owner.owner_revision
                    && owner.privacy == facet_owner.privacy => {}
            _ => failures.push("memory_facet_owner_doc_owner_binding_drift".to_string()),
        }
        if after_facet_owners
            .insert(facet_owner.owner_ref.clone(), facet_owner)
            .is_some()
        {
            failures.push("memory_facet_owner_doc_duplicate".to_string());
        }
    }

    if owners.keys().collect_btree_set() != after_facet_owners.keys().collect_btree_set() {
        failures.push("memory_facet_owner_doc_exact_closure_drift".to_string());
    }

    let mut expected_manifest_owner_versions: Vec<MemoryFacetOwnerVersion> = closure
        .manifest
        .before
        .as_ref()
        .map(|manifest| {
            manifest
                .owner_versions
                .iter()
                .filter(|owner| !touched_owner_refs.contains(&owner.owner_ref))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut touched_after_posting_owners: BTreeMap<String, Vec<MemoryFacetOwnerVersion>> =
        BTreeMap::new();
    for owner in after_facet_owners
        .values()
        .filter(|owner| owner.privacy.projection_content_allowed())
    {
        let version = MemoryFacetOwnerVersion {
            owner_ref: owner.owner_ref.clone(),
            owner_revision: owner.owner_revision,
            facet_index_revision: owner.facet_index_revision,
        };
        expected_manifest_owner_versions.push(version.clone());
        match owner.posting_keys_for_subject(subject_id) {
            Ok(keys) => {
                for key in keys {
                    touched_after_posting_owners
                        .entry(key)
                        .or_default()
                        .push(version.clone());
                }
            }
            Err(_) => failures.push("memory_facet_owner_posting_derivation_failed".to_string()),
        }
    }
    expected_manifest_owner_versions.compact_sort();
    for entries in touched_after_posting_owners.values_mut() {
        entries.compact_sort();
        entries.dedup();
    }

    let before_manifest_posting_revs: BTreeMap<&str, u64> = closure
        .manifest
        .before
        .as_ref()
        .map(|manifest| {
            manifest
                .posting_revisions
                .iter()
                .map(|entry| (entry.posting_key.as_str(), entry.revision))
                .collect()
        })
        .unwrap_or_default();

    let mut affected_posting_keys = touched_before_posting_keys;
    affected_posting_keys.extend(touched_after_posting_owners.keys().cloned());

    let mut seen_posting_keys = BTreeSet::new();
    let mut after_touched_posting_revs: BTreeMap<String, u64> = BTreeMap::new();
    for image in &closure.postings {
        let logical_key = image
            .after
            .as_ref()
            .or(image.before.as_ref())
            .map(|posting| posting.posting_key.as_str())
            .unwrap_or_default();
        if image.physical_key != logical_key {
            failures.push("memory_facet_posting_physical_key_drift".to_string());
        }
        if !seen_posting_keys.insert(image.physical_key.clone()) {
            failures.push("memory_facet_posting_duplicate".to_string());
        }
        affected_posting_keys.insert(image.physical_key.clone());
        if image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|posting| posting.revision),
                image.after.as_ref().map(|posting| posting.revision),
            )
        {
            failures.push("memory_facet_posting_revision_successor_drift".to_string());
        }
        if image.before.as_ref().map(|posting| posting.revision)
            != before_manifest_posting_revs
                .get(image.physical_key.as_str())
                .copied()
        {
            failures.push("memory_facet_posting_manifest_before_drift".to_string());
        }
        if let Some(before_posting) = image.before.as_ref() {
            if validate_memory_facet_posting_doc(before_posting, memory_space_id, subject_id)
                .is_err()
            {
                failures.push("memory_facet_posting_scope_or_schema_drift".to_string());
            }
        }
        let mut expected_owners: Vec<MemoryFacetOwnerVersion> = image
            .before
            .as_ref()
            .map(|posting| {
                posting
                    .owner_versions
                    .iter()
                    .filter(|owner| !touched_owner_refs.contains(&owner.owner_ref))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(added) = touched_after_posting_owners.get(&image.physical_key) {
            expected_owners.extend(added.iter().cloned());
        }
        expected_owners.compact_sort();
        expected_owners.dedup();

        match image.after.as_ref() {
            None => {
                if !expected_owners.is_empty() {
                    failures.push("memory_facet_posting_owner_exact_closure_drift".to_string());
                }
            }
            Some(posting) => {
                if validate_memory_facet_posting_doc(posting, memory_space_id, subject_id).is_err()
                {
                    failures.push("memory_facet_posting_scope_or_schema_drift".to_string());
                }
                if expected_owners.is_empty() || posting.owner_versions != expected_owners {
                    failures.push("memory_facet_posting_owner_exact_closure_drift".to_string());
                }
                after_touched_posting_revs.insert(posting.posting_key.clone(), posting.revision);
            }
        }
    }
    if seen_posting_keys != affected_posting_keys {
        failures.push("memory_facet_posting_exact_closure_drift".to_string());
    }

    let mut expected_posting_revisions: Vec<MemoryFacetPostingRevision> = closure
        .manifest
        .before
        .as_ref()
        .map(|manifest| {
            manifest
                .posting_revisions
                .iter()
                .filter(|entry| !affected_posting_keys.contains(&entry.posting_key))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for (posting_key, revision) in after_touched_posting_revs {
        expected_posting_revisions.push(MemoryFacetPostingRevision {
            posting_key,
            revision,
        });
    }
    expected_posting_revisions.compact_sort();

    match closure.manifest.after.as_ref() {
        None if expected_manifest_owner_versions.is_empty()
            && expected_posting_revisions.is_empty() => {}
        None => failures.push("memory_facet_manifest_missing".to_string()),
        Some(manifest) => {
            if validate_memory_facet_manifest_doc(manifest, memory_space_id, subject_id).is_err() {
                failures.push("memory_facet_manifest_scope_or_schema_drift".to_string());
            }
            if manifest.owner_versions != expected_manifest_owner_versions
                || manifest.posting_revisions != expected_posting_revisions
                || manifest.owner_doc_count != expected_manifest_owner_versions.len()
                || manifest.posting_doc_count != expected_posting_revisions.len()
            {
                failures.push("memory_facet_manifest_exact_closure_drift".to_string());
            }
        }
    }

    GovernedPostImageValidation::from_failures(failures)
}
