//! Clean portable `MemoryStorage`-backed `export_memory_space` and `import_memory_space`.
//! Works uniformly across `InMemory`, `Embedded`, and `Sqlite` backends.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    ProceduralFeedbackJobV2, MEMORY_FACET_POSTING_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::{
    scoped_visual_media_owners, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::procedural_store::source_dependents::append_source_dependents_in_snapshot;
use crate::runtime::recall_store::index::CONVERSATION_RECALL_MANIFEST_NAMESPACE;
use crate::runtime::recall_store::manifests::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE;
use crate::runtime::recall_store::{
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
};
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::runtime::transcript_store::cursor::fresh_keyring;
use crate::runtime::transcript_store::keys::keyring_key;
use crate::storage::archive::mutation_receipt_included_in_archive;
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::schema::{
    archive_blob_namespaces, lookup_blob_namespace, lookup_json_namespace, ArchiveDocumentPolicy,
    ScopedReplacePreservePolicy, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::transcript_index::is_derived_transcript_query_namespace;
use crate::storage::types::{
    MemoryStoreEvent, Mutation, StoreSnapshot, WriteBatch, WritePrivilege,
};

use super::closure_rebuild::validate_scoped_governed_closure;
use super::disclosure::{
    archive_event_is_disclosed, event_is_protected_owner, event_matches_archive_scope,
    json_document_is_protected_owner, ArchiveEventDisclosure,
};
use super::graph_and_manifest_rebuild::rebuild_disclosed_recall_manifest_closure;
use super::projection::{
    project_shared_program_archive, project_subject_archive, reconcile_transcript_non_regression,
    validate_visual_archive_import_against_live,
};
use super::scope_ownership::{
    collect_scoped_json_addresses_in_snapshot, json_document_belongs_to_scope,
    validate_scoped_snapshot_ownership,
};
use super::types::{
    empty_v37_snapshot, governed_scope_archive_root_from_snapshot, require_visual_archive_scope,
    verify_archive_closure, CleanArchiveExportReport, CleanArchiveImportReport, CleanScopedArchive,
};

const EXPORT_STAGE: &str = "memory_space_export";
const IMPORT_STAGE: &str = "memory_space_import";

pub(super) fn collect_owned_blob_keys(
    live_docs: &BTreeMap<(String, String), Value>,
    scope: &MemoryArchiveScope,
    include_private: bool,
) -> Result<BTreeMap<&'static str, BTreeSet<String>>> {
    let mut out = BTreeMap::<&'static str, BTreeSet<String>>::new();
    if scope.mounted_subject_id().is_none() || !include_private {
        return Ok(out);
    }
    let flat: Vec<(&str, &str, &Value)> = live_docs
        .iter()
        .map(|((ns, k), v)| (ns.as_str(), k.as_str(), v))
        .collect();
    let media_keys: BTreeSet<String> =
        scoped_visual_media_owners(scope.memory_space_id(), scope.mounted_subject_id(), &flat)?
            .into_keys()
            .collect();
    if !media_keys.is_empty() {
        out.insert(PERCEPTION_MEDIA_NAMESPACE, media_keys);
    }
    let items: BTreeMap<String, Value> = live_docs
        .iter()
        .filter(|((ns, _), _)| ns == crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
        .map(|((_, k), v)| (k.clone(), v.clone()))
        .collect();
    if !items.is_empty() {
        let tx_keys: BTreeSet<String> =
            crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners(&items)?
                .into_keys()
                .collect();
        if !tx_keys.is_empty() {
            out.insert(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, tx_keys);
        }
    }
    Ok(out)
}

pub(crate) fn is_mixed_root_namespace(ns: &str) -> bool {
    matches!(
        ns,
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
            | CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
            | MEMORY_FACET_POSTING_NAMESPACE
            | MEMORY_GRAPH_MANIFEST_NAMESPACE
    )
}

pub(crate) fn export_memory_space(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<CleanArchiveExportReport> {
    export_impl(platform, request, runtime_budget, false)
}

pub(crate) fn export_memory_space_with_visual_media(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<CleanArchiveExportReport> {
    require_visual_archive_scope(&request)?;
    export_impl(platform, request, runtime_budget, true)
}

fn export_impl(
    platform: &ScopedStoragePlatform,
    request: MemorySpaceExportRequest,
    runtime_budget: Option<&RuntimeBudgetReport>,
    include_visual_media: bool,
) -> Result<CleanArchiveExportReport> {
    request.scope.validate()?;
    let scope = request.scope;
    let policy = request.private_material_policy;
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
    let mut snapshot = empty_v37_snapshot();

    platform.storage().with_snapshot(|snap| {
        if scope.mounted_subject_id().is_some() {
            let docs = collect_scoped_json_addresses_in_snapshot(snap, &scope, true, capacity)?;
            for ((ns, k), v) in docs {
                snapshot.json.entry(ns).or_default().insert(k, v);
            }
            if include_visual_media {
                let flat: Vec<(&str, &str, &Value)> = snapshot
                    .json
                    .iter()
                    .flat_map(|(ns, m)| m.iter().map(move |(k, v)| (ns.as_str(), k.as_str(), v)))
                    .collect();
                for media_key in
                    scoped_visual_media_owners(scope.memory_space_id(), scope.mounted_subject_id(), &flat)?
                        .into_keys()
                {
                    if let Some(bytes) = snap.get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_key)? {
                        snapshot
                            .blobs
                            .entry(PERCEPTION_MEDIA_NAMESPACE.to_string())
                            .or_default()
                            .insert(media_key, bytes);
                    }
                }
            }
            if policy.includes_private() {
                if let Some(items) =
                    snapshot.json.get(crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
                {
                    for blob_key in
                        crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners(items)?
                            .into_keys()
                    {
                        if let Some(bytes) =
                            snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &blob_key)?
                        {
                            snapshot
                                .blobs
                                .entry(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string())
                                .or_default()
                                .insert(blob_key, bytes);
                        }
                    }
                }
            }
        }
        snapshot.events = snap
            .read_events()?
            .into_iter()
            .filter(|ev| event_matches_archive_scope(ev, &scope) && !event_is_protected_owner(ev))
            .collect();
        Ok(())
    })?;

    let privacy_redactions = if scope.mounted_subject_id().is_some() {
        let (count, _disclosure) = project_subject_archive(
            &mut snapshot,
            &scope,
            policy.includes_private(),
            include_visual_media,
            capacity,
            budget
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
        )?;
        count
    } else {
        project_shared_program_archive(&mut snapshot, &scope, policy)?
    };

    enforce_snapshot_export_budget(&snapshot, capacity)?;
    let root = governed_scope_archive_root_from_snapshot(&snapshot, scope.clone(), policy)?;
    Ok(CleanArchiveExportReport {
        scope,
        private_material_policy: policy,
        archive: CleanScopedArchive { root, snapshot },
        privacy_redactions,
    })
}

pub(crate) fn enforce_snapshot_export_budget(
    snapshot: &StoreSnapshot,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let mut json_event_bytes = 0usize;
    for docs in snapshot.json.values() {
        for v in docs.values() {
            let len = bm_core::compact_runtime::json::to_vec(v)
                .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?
                .len();
            json_event_bytes = json_event_bytes.saturating_add(len);
        }
    }
    for ev in &snapshot.events {
        let len = bm_core::compact_runtime::json::to_vec(ev)
            .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?
            .len();
        json_event_bytes = json_event_bytes.saturating_add(len);
    }
    let blob_bytes: usize = snapshot
        .blobs
        .values()
        .flat_map(|m| m.values())
        .map(Vec::len)
        .sum();
    if json_event_bytes > capacity.export_max_bytes.min(capacity.snapshot_max_bytes) {
        return Err(budget_error(format!(
            "archive JSON/event bytes {json_event_bytes} exceed export/snapshot budget"
        )));
    }
    if blob_bytes > capacity.blob_max_bytes {
        return Err(budget_error(format!(
            "archive blob bytes {blob_bytes} exceed blob budget {}",
            capacity.blob_max_bytes
        )));
    }
    Ok(())
}

pub(crate) fn import_memory_space(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    expected_policy: MemorySpacePrivateMaterialPolicy,
    archive: CleanScopedArchive,
    runtime_budget: Option<&RuntimeBudgetReport>,
) -> Result<CleanArchiveImportReport> {
    scope.validate()?;
    scope.validate_exact_identity(&archive.root.scope)?;
    if archive.root.private_material_policy != expected_policy {
        return Err(Error::config(
            IMPORT_STAGE,
            "archive private material policy does not match expected policy",
        ));
    }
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
    verify_archive_closure(&archive.root, &archive.snapshot)?;
    if archive
        .snapshot
        .json
        .contains_key(TRANSCRIPT_QUERY_KEYRING_NAMESPACE)
    {
        return Err(Error::config(
            IMPORT_STAGE,
            "typed memory-space archive must not carry transcript cursor authority",
        ));
    }
    if archive
        .snapshot
        .json
        .contains_key(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE)
    {
        return Err(Error::config(
            IMPORT_STAGE,
            "a memory archive cannot install a live visual source authorization",
        ));
    }
    validate_scoped_snapshot_ownership(&archive.snapshot, &scope, capacity)?;
    validate_scoped_governed_closure(&archive.snapshot, &scope, capacity)?;

    let include_private = expected_policy.includes_private();
    let mut incoming = archive.snapshot.clone();
    let mut report = CleanArchiveImportReport {
        imported_scope: scope.clone(),
        archive_root: archive.root.clone(),
        deleted_json_docs: 0,
        inserted_json_docs: 0,
        deleted_events: 0,
        inserted_events: 0,
    };
    let _tx_guard = platform.lock_transaction(IMPORT_STAGE)?;

    let (batch, deleted_json, inserted_json, deleted_events, inserted_events) =
        platform.storage().with_snapshot(|snap| {
            let expected_gen = snap.generation()?;
            let live_docs = if scope.mounted_subject_id().is_some() {
                collect_scoped_json_addresses_in_snapshot(snap, &scope, true, capacity)?
            } else {
                BTreeMap::new()
            };

            // Reconcile local taints (AlwaysPreserveLocal; reject differing incoming taint).
            if let Some(inc_taints) = incoming.json.get_mut(PERCEPTION_TURN_TAINT_NAMESPACE) {
                let mut drop_identical = Vec::new();
                for (k, v) in inc_taints.iter() {
                    if let Some(live_val) =
                        live_docs.get(&(PERCEPTION_TURN_TAINT_NAMESPACE.to_string(), k.clone()))
                    {
                        if live_val != v {
                            return Err(Error::conflict(
                                IMPORT_STAGE,
                                format!("incoming perception taint conflicts with local taint {k}"),
                            ));
                        }
                        drop_identical.push(k.clone());
                    }
                }
                for k in drop_identical {
                    inc_taints.remove(&k);
                }
                if inc_taints.is_empty() {
                    incoming.json.remove(PERCEPTION_TURN_TAINT_NAMESPACE);
                }
            }

            // Reconcile settled transcript turns & preserve local learning evidence.
            if scope.mounted_subject_id().is_some() {
                let live_turns: BTreeMap<String, Value> = live_docs
                    .iter()
                    .filter(|((ns, _), _)| ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                    .map(|((_, k), v)| (k.clone(), v.clone()))
                    .collect();
                let live_jobs: Vec<ProceduralFeedbackJobV2> = snap
                    .list_json_prefix(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, "")?
                    .into_iter()
                    .map(|(_, v)| {
                        bm_core::compact_runtime::json::from_value(v)
                            .map_err(|e| Error::config(IMPORT_STAGE, e.to_string()))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let mut inc_turns = incoming
                    .json
                    .remove(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                    .unwrap_or_default();
                let rebound = reconcile_transcript_non_regression(
                    &scope,
                    &live_turns,
                    &live_jobs,
                    &mut inc_turns,
                )?;
                if !inc_turns.is_empty() {
                    incoming.json.insert(
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        inc_turns,
                    );
                }
                if rebound {
                    rebuild_disclosed_recall_manifest_closure(&mut incoming)?;
                }

                let empty_map = BTreeMap::new();
                let episodes = incoming
                    .json
                    .get(PERCEPTION_EPISODE_NAMESPACE)
                    .unwrap_or(&empty_map);
                let hist_auths = incoming
                    .json
                    .get(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE)
                    .unwrap_or(&empty_map);
                validate_visual_archive_import_against_live(
                    &scope,
                    episodes,
                    hist_auths,
                    |ns, k| snap.get_json(ns, k),
                )?;
            }

            // On ExcludePrivate, compute live public projection once so mixed native roots remain untouched.
            let mut preserve_live_mixed_roots = BTreeSet::<(String, String)>::new();
            if !include_private && scope.mounted_subject_id().is_some() {
                let mut live_snap = empty_v37_snapshot();
                for ((ns, k), v) in &live_docs {
                    if !json_document_is_protected_owner(ns, v)?
                        && ns != TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                        && ns != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                    {
                        live_snap
                            .json
                            .entry(ns.clone())
                            .or_default()
                            .insert(k.clone(), v.clone());
                    }
                }
                let _ = project_subject_archive(
                    &mut live_snap,
                    &scope,
                    false,
                    false,
                    capacity,
                    budget
                        .governed_state_budget
                        .max_retained_long_term_revisions_per_owner,
                )?;
                for ((ns, k), live_val) in &live_docs {
                    if !is_mixed_root_namespace(ns) {
                        continue;
                    }
                    let projected_val = live_snap.json.get(ns).and_then(|m| m.get(k));
                    if projected_val != Some(live_val) {
                        let inc_val = incoming.json.get(ns).and_then(|m| m.get(k));
                        if inc_val != projected_val {
                            return Err(Error::conflict(
                                IMPORT_STAGE,
                                format!("public archive conflicts with live mixed root {ns}/{k}"),
                            ));
                        }
                        preserve_live_mixed_roots.insert((ns.clone(), k.clone()));
                    }
                }
            }

            // Build atomic WriteBatch pinned to expected_gen.
            let mut batch = WriteBatch::new(format!("archive_import_{}", scope.memory_space_id()))
                .with_privilege(WritePrivilege::Standard)
                .with_expected_generation(expected_gen);

            let mut deleted_json = 0usize;
            let mut preserved_keys = BTreeSet::<(String, String)>::new();
            for ((ns, k), v) in &live_docs {
                if preserve_live_mixed_roots.contains(&(ns.clone(), k.clone())) {
                    preserved_keys.insert((ns.clone(), k.clone()));
                    continue;
                }
                let Some(spec) = lookup_json_namespace(ns) else {
                    continue;
                };
                if !spec.archive_policy.is_archive_eligible()
                    || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
                    || (spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted
                        && !incoming.json.contains_key(ns))
                    || (!include_private && spec.archive_policy.requires_private_archive())
                {
                    preserved_keys.insert((ns.clone(), k.clone()));
                    continue;
                }
                if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
                    && !mutation_receipt_included_in_archive(v, include_private)?
                {
                    preserved_keys.insert((ns.clone(), k.clone()));
                    continue;
                }
                if json_document_belongs_to_scope(ns, k, v, &scope)
                    && incoming.json.get(ns).and_then(|m| m.get(k)).is_none()
                {
                    batch.mutations.push(Mutation::DeleteJsonIfPresent {
                        namespace: ns.clone(),
                        key: k.clone(),
                    });
                    deleted_json += 1;
                }
            }

            let mut inserted_json = 0usize;
            let needs_keyring = incoming.json.keys().any(|ns| {
                ns == CONVERSATION_RECALL_MANIFEST_NAMESPACE
                    || is_derived_transcript_query_namespace(ns)
            });
            for (ns, docs) in &incoming.json {
                for (k, v) in docs {
                    if preserve_live_mixed_roots.contains(&(ns.clone(), k.clone())) {
                        continue;
                    }
                    if preserved_keys.contains(&(ns.clone(), k.clone())) {
                        return Err(Error::config(
                            IMPORT_STAGE,
                            format!("cannot overwrite preserved local document {ns}/{k}"),
                        ));
                    }
                    let unchanged = live_docs
                        .get(&(ns.clone(), k.clone()))
                        .is_some_and(|old| old == v);
                    if !unchanged {
                        batch.mutations.push(Mutation::PutJson {
                            namespace: ns.clone(),
                            key: k.clone(),
                            value: v.clone(),
                        });
                        inserted_json += 1;
                    }
                }
            }
            if needs_keyring {
                let ring = fresh_keyring(scope.memory_space_id(), current_unix_secs())?;
                let val = bm_core::compact_runtime::json::to_value(ring)
                    .map_err(|e| Error::config(IMPORT_STAGE, e.to_string()))?;
                batch.mutations.push(Mutation::PutJson {
                    namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                    key: keyring_key(scope.memory_space_id()),
                    value: val,
                });
            }

            // Blobs (Subject scope only; delete only blobs owned by live_docs to protect siblings).
            if scope.mounted_subject_id().is_some() {
                let owned_blobs = collect_owned_blob_keys(&live_docs, &scope, include_private)?;
                for ns in archive_blob_namespaces() {
                    if !include_private
                        && lookup_blob_namespace(ns)
                            .is_some_and(|s| s.archive_policy.requires_private_archive())
                    {
                        continue;
                    }
                    let inc_ns = incoming.blobs.get(ns);
                    if let Some(live_keys) = owned_blobs.get(ns) {
                        for k in live_keys {
                            if inc_ns.is_none_or(|m| !m.contains_key(k)) {
                                batch.mutations.push(Mutation::DeleteBlobIfPresent {
                                    namespace: ns.to_string(),
                                    key: k.clone(),
                                });
                            }
                        }
                    }
                    if let Some(blobs) = inc_ns {
                        for (k, bytes) in blobs {
                            batch.mutations.push(Mutation::PutBlob {
                                namespace: ns.to_string(),
                                key: k.clone(),
                                bytes: bytes.clone(),
                            });
                        }
                    }
                }
            }

            // Disclosed events: replace only matching disclosed events; keep hidden/sibling events.
            let disclosure = ArchiveEventDisclosure::default();
            let live_events: Vec<MemoryStoreEvent> = snap
                .read_events()?
                .into_iter()
                .filter(|ev| {
                    event_matches_archive_scope(ev, &scope)
                        && !event_is_protected_owner(ev)
                        && archive_event_is_disclosed(ev, expected_policy, false)
                })
                .collect();
            let live_ev_ids: BTreeSet<String> =
                live_events.iter().map(|e| e.event_id.clone()).collect();
            let inc_ev_ids: BTreeSet<String> =
                incoming.events.iter().map(|e| e.event_id.clone()).collect();
            let mut deleted_events = 0usize;
            for id in live_ev_ids.difference(&inc_ev_ids) {
                batch.mutations.push(Mutation::DeleteEventIfPresent {
                    event_id: id.clone(),
                });
                deleted_events += 1;
            }
            let mut inserted_events = 0usize;
            for ev in &incoming.events {
                if !disclosure.permits(ev, expected_policy) {
                    return Err(Error::config_code(IMPORT_STAGE, "event_outside_disclosure"));
                }
                if !live_ev_ids.contains(&ev.event_id) {
                    batch.mutations.push(Mutation::AppendEvent(ev.clone()));
                    inserted_events += 1;
                }
            }

            let event_scope = platform.config().event_scope().clone();
            append_source_dependents_in_snapshot(
                snap,
                &event_scope,
                &mut batch,
                None,
                current_unix_secs(),
                capacity,
            )?;
            Ok((
                batch,
                deleted_json,
                inserted_json,
                deleted_events,
                inserted_events,
            ))
        })?;

    platform.storage().commit(batch)?;
    report.deleted_json_docs = deleted_json;
    report.inserted_json_docs = inserted_json;
    report.deleted_events = deleted_events;
    report.inserted_events = inserted_events;
    Ok(report)
}
