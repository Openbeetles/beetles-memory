//! Single-snapshot paged read-only archive root inspection (`MemoryRuntime::inspect_memory_space_archive_root`).
//!
//! Computes the exact `GovernedScopeArchiveRootV2` digest without materializing a full portable
//! export payload, without tripping `enforce_snapshot_export_budget`, and without emitting an
//! `export.memory_space` audit event.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE;
use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ops::{GovernedScopeArchiveRootV2, MemoryArchiveScope, MemorySpaceExportRequest};
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners;
use crate::runtime::transcript_store::keys::is_valid_transcript_blob_key;
use crate::runtime::MemoryRuntime;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{
    archive_json_namespaces, lookup_json_namespace, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
};

use super::disclosure::{
    event_is_protected_owner, event_matches_archive_scope, json_document_is_protected_owner,
    snapshot_doc_requires_private_export, ArchiveEventDisclosure,
};
use super::paged_staging::{visit_json_namespace_paged, ARCHIVE_SCAN_PAGE_SIZE};
use super::projection::{
    project_public_subject_archive_for_inspect, project_subject_archive_with_blob_fallback,
};
use super::scope_ownership::{
    expand_one_doc_dependencies, json_document_belongs_to_scope, root_addresses_for_scope,
};
use super::types::{build_v37_archive_root, empty_v37_snapshot, CanonicalArchiveEntry};

const ARCHIVE_ROOT_INSPECT_STAGE: &str = "memory_space_archive_root";

/// Collects scoped subject JSON documents inside `live_snap` for read-only root inspection.
///
/// Always skips `MEMORY_MUTATION_RECEIPT_NAMESPACE` (stream-hashed separately so receipt JSON
/// is never retained in memory and canonical addresses cannot collide). When `!include_private`,
/// skips `PrivateArchiveOnly` namespaces while retaining all `PublicClosure` and
/// `PerDocumentPrivacyClass` documents so private/visual-derived long-term and evidence pruning
/// computes the exact same closure and `ArchiveEventDisclosure` as full `export_memory_space`.
fn collect_inspect_subject_json(
    live_snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    include_private: bool,
    capacity: StoreCapacityBudget,
) -> Result<BTreeMap<(String, String), Value>> {
    let mut all = BTreeMap::new();
    for ns in archive_json_namespaces() {
        if ns == MEMORY_MUTATION_RECEIPT_NAMESPACE {
            continue;
        }
        let Some(spec) = lookup_json_namespace(ns) else {
            continue;
        };
        if !include_private && spec.archive_policy.is_private_only_namespace() {
            continue;
        }
        visit_json_namespace_paged(live_snap, ns, |k, v| {
            if json_document_belongs_to_scope(ns, k, v, scope) {
                all.insert((ns.to_string(), k.to_string()), v.clone());
            }
            Ok(())
        })?;
    }
    for addr in root_addresses_for_scope(scope)? {
        if addr.0 == MEMORY_MUTATION_RECEIPT_NAMESPACE || all.contains_key(&addr) {
            continue;
        }
        if !include_private
            && lookup_json_namespace(&addr.0)
                .is_some_and(|spec| spec.archive_policy.is_private_only_namespace())
        {
            continue;
        }
        if let Some(v) = live_snap.get_json(&addr.0, &addr.1)? {
            all.insert(addr, v);
        }
    }
    let mut deps = BTreeSet::new();
    loop {
        deps.clear();
        for ((ns, k), v) in &all {
            expand_one_doc_dependencies(ns, k, v, scope, capacity.kv_max_entries, &mut deps)?;
        }
        let mut added = false;
        for addr in &deps {
            if addr.0 == MEMORY_MUTATION_RECEIPT_NAMESPACE || all.contains_key(addr) {
                continue;
            }
            let Some(spec) = lookup_json_namespace(&addr.0) else {
                continue;
            };
            if !spec.archive_policy.is_archive_eligible()
                || (!include_private && spec.archive_policy.is_private_only_namespace())
            {
                continue;
            }
            if let Some(v) = live_snap.get_json(&addr.0, &addr.1)? {
                all.insert(addr.clone(), v);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    Ok(all)
}

pub(crate) fn inspect_memory_space_archive_root(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<GovernedScopeArchiveRootV2> {
    request.scope.validate()?;
    let scope = request.scope;
    let policy = request.private_material_policy;
    let include_private = policy.includes_private();
    let owned_budget;
    let budget = match runtime_budget {
        Some(b) => b,
        None => {
            owned_budget = platform
                .storage()
                .runtime_budget(current_unix_secs().max(1));
            &owned_budget
        }
    };
    let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
    let max_retained_ltm_revisions = budget
        .governed_state_budget
        .max_retained_long_term_revisions_per_owner;

    let mut entries = Vec::<CanonicalArchiveEntry>::new();
    platform.storage().with_snapshot(|live_snap| {
        if scope.mounted_subject_id().is_some() {
            visit_json_namespace_paged(live_snap, MEMORY_MUTATION_RECEIPT_NAMESPACE, |k, v| {
                if !json_document_belongs_to_scope(MEMORY_MUTATION_RECEIPT_NAMESPACE, k, v, &scope)
                {
                    return Ok(());
                }
                if json_document_is_protected_owner(MEMORY_MUTATION_RECEIPT_NAMESPACE, v)? {
                    return Ok(());
                }
                if !include_private
                    && snapshot_doc_requires_private_export(MEMORY_MUTATION_RECEIPT_NAMESPACE, v)
                {
                    return Ok(());
                }
                entries.push(CanonicalArchiveEntry::json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    k,
                    v,
                )?);
                Ok(())
            })?;

            let mut snapshot = empty_v37_snapshot();
            for ((ns, k), v) in
                collect_inspect_subject_json(live_snap, &scope, include_private, capacity)?
            {
                snapshot.json.entry(ns).or_default().insert(k, v);
            }

            let disclosure = if include_private {
                let (_, d) = project_subject_archive_with_blob_fallback(
                    &mut snapshot,
                    Some(live_snap),
                    &scope,
                    true,
                    false,
                    capacity,
                    max_retained_ltm_revisions,
                )?;
                d
            } else {
                project_public_subject_archive_for_inspect(
                    &mut snapshot,
                    &scope,
                    capacity,
                    max_retained_ltm_revisions,
                )?
            };

            if include_private {
                if let Some(items) = snapshot.json.get(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE) {
                    let owners = scoped_transcript_blob_owners(items)?;
                    for (blob_key, (byte_len, sha256)) in owners {
                        let bytes = live_snap
                            .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &blob_key)?
                            .ok_or_else(|| {
                                Error::config(
                                    ARCHIVE_ROOT_INSPECT_STAGE,
                                    "archive omits or adds an owned blob",
                                )
                            })?;
                        if !is_valid_transcript_blob_key(&blob_key)
                            || bytes.len() as u64 != byte_len
                            || format!("{:x}", Sha256::digest(&bytes)) != sha256
                        {
                            return Err(Error::config(
                                ARCHIVE_ROOT_INSPECT_STAGE,
                                "transcript blob bytes differ from their typed item owner",
                            ));
                        }
                        entries.push(CanonicalArchiveEntry::blob(
                            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                            &blob_key,
                            &bytes,
                        )?);
                        drop(bytes);
                    }
                }
            }

            for (ns, docs) in &snapshot.json {
                for (k, v) in docs {
                    entries.push(CanonicalArchiveEntry::json(ns, k, v)?);
                }
            }
            drop(snapshot);

            live_snap.visit_events_paged(ARCHIVE_SCAN_PAGE_SIZE, &mut |ev| {
                if event_matches_archive_scope(ev, &scope)
                    && !event_is_protected_owner(ev)
                    && disclosure.permits(ev, policy)
                {
                    let val = bm_core::compact_runtime::json::to_value(ev)
                        .map_err(|e| Error::config(ARCHIVE_ROOT_INSPECT_STAGE, e.to_string()))?;
                    entries.push(CanonicalArchiveEntry::event(&ev.plane, &ev.event_id, &val)?);
                }
                Ok(())
            })?;
        } else {
            let disclosure = ArchiveEventDisclosure::default();
            live_snap.visit_events_paged(ARCHIVE_SCAN_PAGE_SIZE, &mut |ev| {
                if event_matches_archive_scope(ev, &scope)
                    && !event_is_protected_owner(ev)
                    && disclosure.permits(ev, policy)
                {
                    let val = bm_core::compact_runtime::json::to_value(ev)
                        .map_err(|e| Error::config(ARCHIVE_ROOT_INSPECT_STAGE, e.to_string()))?;
                    entries.push(CanonicalArchiveEntry::event(&ev.plane, &ev.event_id, &val)?);
                }
                Ok(())
            })?;
        }
        Ok(())
    })?;

    build_v37_archive_root(scope, policy, entries)
}

impl MemoryRuntime {
    /// Computes the governed archive root digest for a memory space scope in read-only mode
    /// without materializing a full portable export payload or emitting an export audit event.
    pub fn inspect_memory_space_archive_root(
        &self,
        mut request: MemorySpaceExportRequest,
    ) -> Result<GovernedScopeArchiveRootV2> {
        self.ensure_visible(
            "inspect.memory_space_archive_root",
            self.capabilities.export,
        )?;
        request.scope = self.ensure_runtime_archive_scope(
            "inspect.memory_space_archive_root",
            &request.scope,
            request.private_material_policy,
        )?;
        let runtime_budget = self.runtime_budget();
        inspect_memory_space_archive_root(
            &self.config.store_platform,
            request,
            Some(&runtime_budget),
        )
    }
}
