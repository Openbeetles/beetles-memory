//! Bounded `BMSCOPE\x02` streaming import & restore to new SQLite via `DeleteStrict` staging
//! and atomic `ATTACH`-based exact-address swap.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::{Error, ErrorClass, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::{
    PERCEPTION_MEDIA_NAMESPACE, PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::recall_store::index::{
    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};
use crate::runtime::recall_store::manifests::RECALL_OWNER_SCOPE_BINDING_NAMESPACE;
use crate::runtime::scoped_adapters::maintenance_hook::SdkDomainMaintenanceHook;
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::runtime::transcript_store::cursor::fresh_keyring;
use crate::runtime::transcript_store::keys::keyring_key;
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::sqlite::archive_swap::ExactScopeSwapSpec;
use crate::storage::transcript_index::is_derived_transcript_query_namespace;
use crate::storage::types::{Mutation, Precondition, WriteBatch, WritePrivilege};
use crate::storage::MemoryStorage;

use super::disclosure::{event_is_protected_owner, event_matches_archive_scope};
use super::paged_staging::{
    collect_scoped_blob_keys_from_snapshot, open_staging_work_sqlite,
    stage_scoped_json_into_work_sqlite, visit_json_namespace_paged, StagedScopeSummary,
    LIVE_RECONCILE_DB_FILE,
};
use super::snapshot_verify::validate_admitted_stream_in_snapshot;
use super::staging::{validate_archive_destination_preflight, Staging};
use super::stream_export::page_budget;
use super::stream_reader::{check_progress, GovernedStreamReader};
use super::target_reconcile::{
    check_incoming_event_disclosure, classify_live_row_for_private_import,
    classify_live_target_preservation, plan_archive_source_dependents_in_snapshot,
    plan_restore_source_dependents_in_snapshot, reconcile_stream_taints_turns_and_visual,
};
use super::types::{ArchiveDataRow, CleanArchiveStreamReport, ARCHIVE_STREAM_STAGE};

fn load_into_staged_sqlite(
    source: &mut GovernedStreamReader,
    staging: &Staging,
    platform: &ScopedStoragePlatform,
    capacity: StoreCapacityBudget,
    restored_authority: Option<&bm_core::memory::authorization::SubjectAuthorityRoot>,
    on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
) -> Result<(MemoryStorage, CleanArchiveStreamReport)> {
    let cfg = {
        #[cfg(feature = "nonproduction-replay-harness")]
        let mut cfg = StoreBackendConfig::sqlite(staging.payload(), platform.config().profile())?
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict)
            .with_event_scope(platform.config().event_scope().clone());
        #[cfg(not(feature = "nonproduction-replay-harness"))]
        let cfg = StoreBackendConfig::sqlite(staging.payload(), platform.config().profile())?
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict)
            .with_event_scope(platform.config().event_scope().clone());
        #[cfg(feature = "nonproduction-replay-harness")]
        {
            cfg = cfg.with_nonproduction_runtime_budget_limits(
                platform.config().nonproduction_runtime_budget_limits(),
            );
        }
        cfg
    };
    let staged = MemoryStorage::open(cfg)?;
    if let Some(root) = restored_authority {
        SubjectAuthorityStore::new(staged.clone()).initialize_restored_authority(root)?;
    }
    let row_limit = capacity.snapshot_max_bytes.min(capacity.import_max_bytes);
    let mut batch_muts = Vec::new();
    let mut batch_pre = Vec::new();
    let mut seen_json = BTreeSet::<(String, String)>::new();
    let mut seen_blobs = BTreeSet::<(String, String)>::new();
    let mut batch_bytes = 0usize;
    let mut tx_seq = 0u64;
    let flush_docs = |muts: &mut Vec<Mutation>,
                      pre: &mut Vec<Precondition>,
                      sj: &mut BTreeSet<(String, String)>,
                      sb: &mut BTreeSet<(String, String)>,
                      seq: &mut u64|
     -> Result<()> {
        if muts.is_empty() {
            return Ok(());
        }
        *seq += 1;
        let mut batch = WriteBatch::new(format!("stage_docs_{seq}"));
        batch.preconditions = std::mem::take(pre);
        batch.mutations = std::mem::take(muts);
        sj.clear();
        sb.clear();
        staged.commit(batch).map_err(|err| {
            if err.class() == Some(ErrorClass::Conflict) {
                Error::config_code(ARCHIVE_STREAM_STAGE, "duplicate_archive_address")
            } else {
                err
            }
        })?;
        Ok(())
    };
    while let Some((row, bytes)) = source.next_document(row_limit)? {
        if !batch_muts.is_empty()
            && (batch_muts.len() >= 128
                || bytes > page_budget(capacity).saturating_sub(batch_bytes))
        {
            flush_docs(
                &mut batch_muts,
                &mut batch_pre,
                &mut seen_json,
                &mut seen_blobs,
                &mut tx_seq,
            )?;
            batch_bytes = 0;
            check_progress(on_progress, 0)?;
        }
        batch_bytes = batch_bytes.saturating_add(bytes);
        match row {
            ArchiveDataRow::Json(doc) => {
                if !seen_json.insert((doc.namespace.clone(), doc.key.clone())) {
                    return Err(Error::config_code(
                        ARCHIVE_STREAM_STAGE,
                        "duplicate_archive_address",
                    ));
                }
                batch_pre.push(Precondition::JsonAbsent {
                    namespace: doc.namespace.clone(),
                    key: doc.key.clone(),
                });
                batch_muts.push(Mutation::PutJson {
                    namespace: doc.namespace,
                    key: doc.key,
                    value: doc.value,
                });
            }
            ArchiveDataRow::Blob(blob) => {
                if !seen_blobs.insert((blob.namespace.clone(), blob.key.clone())) {
                    return Err(Error::config_code(
                        ARCHIVE_STREAM_STAGE,
                        "duplicate_archive_address",
                    ));
                }
                batch_pre.push(Precondition::BlobAbsent {
                    namespace: blob.namespace.clone(),
                    key: blob.key.clone(),
                });
                batch_muts.push(Mutation::PutBlob {
                    namespace: blob.namespace,
                    key: blob.key,
                    bytes: blob.value,
                });
            }
        }
    }
    flush_docs(
        &mut batch_muts,
        &mut batch_pre,
        &mut seen_json,
        &mut seen_blobs,
        &mut tx_seq,
    )?;
    let report = source.visit_events(
        capacity,
        |events| {
            tx_seq += 1;
            let mut batch = WriteBatch::new(format!("stage_events_{tx_seq}"));
            for ev in events {
                batch.mutations.push(Mutation::AppendEvent(ev));
            }
            staged.commit(batch)?;
            Ok(())
        },
        on_progress,
    )?;
    Ok((staged, report))
}

fn verify_staged_domains(staged: &MemoryStorage, hook: &SdkDomainMaintenanceHook) -> Result<()> {
    let check = staged.verify_sqlite(Some(hook))?;
    if !check.is_valid() {
        if let Some(f) = check.findings.first() {
            return Err(Error::config(
                ARCHIVE_STREAM_STAGE,
                format!(
                    "restored_database_failed_verification: {} in {}",
                    f.stage,
                    f.namespace.as_deref().unwrap_or("store")
                ),
            ));
        }
        return Err(Error::config_code(
            ARCHIVE_STREAM_STAGE,
            "restored_database_failed_verification",
        ));
    }
    Ok(())
}

/// Restores a `BMSCOPE\x02` stream into a brand-new `DeleteStrict` SQLite database file.
/// Bootstraps `SubjectAuthorityRoot`, installs derived roots via `private_restore_root_in_snapshot`,
/// and publishes only after closure, domain verification, and destination preflight pass.
pub(crate) fn restore_memory_space_stream_to_new_sqlite(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    destination: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    on_progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<CleanArchiveStreamReport> {
    restore_memory_space_stream_with_guard(
        platform,
        scope,
        policy,
        archive_path,
        destination,
        runtime_budget,
        on_progress,
        || Ok(()),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn restore_memory_space_stream_with_guard(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    destination: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    before_publish: impl FnOnce() -> Result<()>,
) -> Result<CleanArchiveStreamReport> {
    super::stream_export::require_sqlite_backend(platform)?;
    scope.validate()?;
    platform.check_mounted_authority()?;
    validate_archive_destination_preflight(destination)?;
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
    let live_root = platform.subject_authority().cloned().or(platform
        .subject_authority_root(scope.memory_space_id())?
        .map(Arc::new));
    let mut reader =
        GovernedStreamReader::open(archive_path, &scope, policy, capacity.import_max_bytes)?;
    let staging = Staging::new(destination)?;
    let (staged, report) = load_into_staged_sqlite(
        &mut reader,
        &staging,
        platform,
        capacity,
        live_root.as_deref(),
        &mut on_progress,
    )?;

    // Validate directly on staged SQLite snapshot (zero full-RAM `export_snapshot()`).
    staged.with_snapshot(|s| validate_admitted_stream_in_snapshot(s, &scope, policy, capacity))?;

    // Install fresh keyring & procedural source dependents inside the unpublished DB.
    let mut derived_batch =
        WriteBatch::new("restore_derived_roots").with_privilege(WritePrivilege::Standard);
    staged.with_snapshot(|s| {
        let needs_keyring = !s
            .list_json_keys_prefix_window(CONVERSATION_RECALL_MANIFEST_NAMESPACE, "", None, 1)?
            .is_empty();
        if needs_keyring {
            let ring = fresh_keyring(scope.memory_space_id(), current_unix_secs())?;
            let val = bm_core::compact_runtime::json::to_value(ring)
                .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
            derived_batch.mutations.push(Mutation::PutJson {
                namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                key: keyring_key(scope.memory_space_id()),
                value: val,
            });
        }
        for (ns, key, value) in
            plan_restore_source_dependents_in_snapshot(s, &scope, "restore_source_deps")?
        {
            derived_batch.mutations.push(Mutation::PutJson {
                namespace: ns,
                key,
                value,
            });
        }
        Ok(())
    })?;
    if !derived_batch.mutations.is_empty() {
        staged.commit(derived_batch)?;
    }

    let hook = SdkDomainMaintenanceHook::from_runtime_budget(budget);
    verify_staged_domains(&staged, &hook)?;
    drop(staged);
    staging.seal_database()?;
    validate_archive_destination_preflight(destination)?;
    before_publish()?;
    staging.publish()?;
    Ok(report)
}

fn can_replace_in_stream_import(ns: &str) -> bool {
    matches!(
        ns,
        CONVERSATION_RECALL_MANIFEST_NAMESPACE
            | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
            | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
            | ARCHIVE_RECALL_ADDRESS_NAMESPACE
            | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
            | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
            | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
            | RECALL_OWNER_SCOPE_BINDING_NAMESPACE
            | CONVERSATION_META_NAMESPACE
            | CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
            | CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE
            | CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE
    ) || is_derived_transcript_query_namespace(ns)
}

/// Imports a `BMSCOPE\x02` stream atomically into a mounted SQLite store via a private
/// same-volume `DeleteStrict` staging DB and `ATTACH`-based exact-address swap.
pub(crate) fn import_memory_space_stream(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    on_progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<CleanArchiveStreamReport> {
    import_memory_space_stream_with_guard(
        platform,
        scope,
        policy,
        archive_path,
        runtime_budget,
        on_progress,
        || Ok(()),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn import_memory_space_stream_with_guard(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
    before_publish: impl FnOnce() -> Result<()>,
) -> Result<CleanArchiveStreamReport> {
    super::stream_export::require_sqlite_backend(platform)?;
    scope.validate()?;
    platform.check_mounted_authority()?;
    let live_path = platform
        .config()
        .data_path()
        .ok_or_else(|| Error::config_code(ARCHIVE_STREAM_STAGE, "sqlite_path_required"))?
        .to_path_buf();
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
    let expected_generation = platform.storage().with_snapshot(|s| s.generation())?;
    let expected_subject_authority = platform
        .subject_authority()
        .map(
            |root| match SubjectAuthorityStore::subject_authority_precondition(root)? {
                Precondition::JsonExact { key, expected, .. } => Ok::<_, Error>((key, expected)),
                _ => Err(Error::config_code(
                    ARCHIVE_STREAM_STAGE,
                    "invalid_subject_authority_precondition",
                )),
            },
        )
        .transpose()?;
    let limit = capacity.import_max_bytes.min(capacity.snapshot_max_bytes);
    let mut reader = GovernedStreamReader::open(archive_path, &scope, policy, limit)?;
    let workspace = Staging::beside(&live_path)?;
    let (staged, report) = load_into_staged_sqlite(
        &mut reader,
        &workspace,
        platform,
        capacity,
        None,
        &mut on_progress,
    )?;

    let include_private = policy.includes_private();
    // Validate staged DB directly via StorageSnapshot (zero full-RAM export_snapshot).
    staged.with_snapshot(|s| validate_admitted_stream_in_snapshot(s, &scope, policy, capacity))?;

    // Stage live target scope into a separate DeleteStrict work DB in 64-row pages so
    // reconciliation never loads full DB snapshots or sibling subjects into RAM.
    let live_work =
        open_staging_work_sqlite(workspace.workspace(), LIVE_RECONCILE_DB_FILE, platform)?;
    let live_summary = if scope.mounted_subject_id().is_some() {
        stage_scoped_json_into_work_sqlite(
            platform.storage(),
            &live_work,
            &scope,
            true,
            None,
            expected_generation,
            capacity,
        )?
    } else {
        StagedScopeSummary::default()
    };

    let mut delete_json = Vec::<(String, String)>::new();
    let mut delete_blobs = Vec::<(String, String)>::new();
    let mut delete_event_ids = Vec::<String>::new();
    let mut extra_derived_json = Vec::<(String, String, Value)>::new();
    let mut staged_rewrite =
        WriteBatch::new("staged_reconcile_rewrite").with_privilege(WritePrivilege::ArchiveImport);
    let mut live_disclosure = super::disclosure::ArchiveEventDisclosure::default();

    staged.with_snapshot(|staged_snap| {
        live_work.with_snapshot(|live_work_snap| {
            platform.storage().with_snapshot(|live_snap| {
                if live_snap.generation()? != expected_generation {
                    return Err(Error::conflict_code(
                        ARCHIVE_STREAM_STAGE,
                        "archive_import_concurrent_generation_conflict",
                    ));
                }

                reconcile_stream_taints_turns_and_visual(
                    ARCHIVE_STREAM_STAGE,
                    &scope,
                    include_private,
                    staged_snap,
                    live_work_snap,
                    live_snap,
                    &mut staged_rewrite.mutations,
                )?;

                // General live-target classification: paged row-by-row on IncludePrivate;
                // target-subject-only from `live_work` on ExcludePrivate.
                let mut preserve_live_keys = BTreeSet::<(String, String)>::new();
                let mut skip_incoming_keys = BTreeSet::<(String, String)>::new();
                if include_private || scope.mounted_subject_id().is_none() {
                    for ns in &live_summary.namespaces {
                        visit_json_namespace_paged(live_work_snap, ns, |k, live_val| {
                            match classify_live_row_for_private_import(ns, live_val, |check_ns| {
                                Ok(!staged_snap
                                    .list_json_keys_prefix_window(check_ns, "", None, 1)?
                                    .is_empty())
                            })? {
                                Some(true) => {
                                    preserve_live_keys.insert((ns.clone(), k.to_string()));
                                }
                                Some(false) => {
                                    delete_json.push((ns.clone(), k.to_string()));
                                }
                                None => {}
                            }
                            Ok(())
                        })?;
                    }
                } else {
                    let mut live_docs = BTreeMap::new();
                    for ns in &live_summary.namespaces {
                        visit_json_namespace_paged(live_work_snap, ns, |k, v| {
                            live_docs.insert((ns.clone(), k.to_string()), v.clone());
                            Ok(())
                        })?;
                    }
                    let (plan, skips) = classify_live_target_preservation(
                        ARCHIVE_STREAM_STAGE,
                        &live_docs,
                        |ns, k| staged_snap.get_json(ns, k),
                        |ns| {
                            Ok(!staged_snap
                                .list_json_keys_prefix_window(ns, "", None, 1)?
                                .is_empty())
                        },
                        &scope,
                        false,
                        capacity,
                        budget
                            .governed_state_budget
                            .max_retained_long_term_revisions_per_owner,
                    )?;
                    preserve_live_keys = plan.preserve_live_keys;
                    delete_json = plan.delete_json;
                    live_disclosure = plan.live_disclosure;
                    skip_incoming_keys = skips;
                }
                for (ns, k) in &skip_incoming_keys {
                    staged_rewrite.mutations.push(Mutation::DeleteJsonIfPresent {
                        namespace: ns.clone(),
                        key: k.clone(),
                    });
                }
                for (ns, k) in &preserve_live_keys {
                    if ns != PERCEPTION_TURN_TAINT_NAMESPACE
                        && !skip_incoming_keys.contains(&(ns.clone(), k.clone()))
                        && staged_snap.get_json(ns, k)?.is_some()
                    {
                        return Err(Error::config(
                            ARCHIVE_STREAM_STAGE,
                            format!("cannot overwrite preserved local document {ns}/{k}"),
                        ));
                    }
                }

            // Fresh keyring when private + recall manifest or derived transcript namespaces exist.
            if include_private {
                let mut needs_keyring = !staged_snap
                    .list_json_keys_prefix_window(
                        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
                        "",
                        None,
                        1,
                    )?
                    .is_empty();
                if !needs_keyring {
                    for spec in crate::storage::schema::JSON_NAMESPACES {
                        if is_derived_transcript_query_namespace(spec.namespace)
                            && !staged_snap
                                .list_json_keys_prefix_window(spec.namespace, "", None, 1)?
                                .is_empty()
                        {
                            needs_keyring = true;
                            break;
                        }
                    }
                }
                if needs_keyring {
                    let ring = fresh_keyring(scope.memory_space_id(), current_unix_secs())?;
                    let val = bm_core::compact_runtime::json::to_value(ring)
                        .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
                    extra_derived_json.push((
                        TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                        keyring_key(scope.memory_space_id()),
                        val,
                    ));
                }
            }

            // Compute procedural_source_dependents updates using scoped event identity & private_restore.
            // Include every source-dependent-relevant staged namespace (mirrors portable_ops.rs).
            let mut incoming_puts = Vec::new();
            for spec in crate::storage::schema::JSON_NAMESPACES {
                if !crate::runtime::procedural_store::source_dependents::is_source_dependent_relevant_namespace(
                    spec.namespace,
                ) || spec.namespace
                    == crate::runtime::recall_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
                {
                    continue;
                }
                visit_json_namespace_paged(staged_snap, spec.namespace, |k, v| {
                    if !preserve_live_keys.contains(&(spec.namespace.to_string(), k.to_string())) {
                        incoming_puts.push((spec.namespace.to_string(), k.to_string(), v.clone()));
                    }
                    Ok(())
                })?;
            }
            let (dep_pre, dep_muts) = plan_archive_source_dependents_in_snapshot(
                live_snap,
                staged_snap,
                &scope,
                &delete_json,
                &incoming_puts,
                current_unix_secs(),
                capacity,
            )?;
            for pre in &dep_pre {
                match pre {
                    Precondition::JsonAbsent { namespace, key } => {
                        if live_snap.get_json(namespace, key)?.is_some() {
                            return Err(Error::conflict_code(
                                ARCHIVE_STREAM_STAGE,
                                "derived_precondition_failed",
                            ));
                        }
                    }
                    Precondition::JsonExact {
                        namespace,
                        key,
                        expected,
                    } => {
                        if live_snap.get_json(namespace, key)?.as_ref() != Some(expected) {
                            return Err(Error::conflict_code(
                                ARCHIVE_STREAM_STAGE,
                                "derived_precondition_failed",
                            ));
                        }
                    }
                    _ => {
                        return Err(Error::config_code(
                            ARCHIVE_STREAM_STAGE,
                            "unsupported_derived_precondition_in_stream_import",
                        ));
                    }
                }
            }
            for m in dep_muts {
                match m {
                    Mutation::PutJson {
                        namespace,
                        key,
                        value,
                    } if matches!(
                        namespace.as_str(),
                        "procedural_source_dependents"
                            | "procedural_subject_validity_roots"
                            | "procedural_feedback_jobs"
                    ) =>
                    {
                        extra_derived_json.push((namespace, key, value));
                    }
                    Mutation::AppendEvent(ev) => {
                        staged_rewrite.mutations.push(Mutation::AppendEvent(ev));
                    }
                    _ => {
                        return Err(Error::config_code(
                            ARCHIVE_STREAM_STAGE,
                            "unexpected_derived_mutation_in_stream_import",
                        ));
                    }
                }
            }
            if scope.mounted_subject_id().is_some() {
                for ns in &live_summary.namespaces {
                    if ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        || can_replace_in_stream_import(ns)
                    {
                        continue;
                    }
                    visit_json_namespace_paged(live_work_snap, ns, |k, live_val| {
                        if preserve_live_keys.contains(&(ns.clone(), k.to_string())) {
                            return Ok(());
                        }
                        if staged_snap.get_json(ns, k)?.as_ref() != Some(live_val) {
                            return Err(Error::conflict(
                                ARCHIVE_STREAM_STAGE,
                                format!("mounted streaming import conflicts with changed target owner {ns}/{k}"),
                            ));
                        }
                        Ok(())
                    })?;
                }
                if include_private {
                    let (media_keys, tx_keys) = collect_scoped_blob_keys_from_snapshot(
                        live_work_snap,
                        &scope,
                        true,
                        true,
                    )?;
                    for k in media_keys {
                        delete_blobs.push((PERCEPTION_MEDIA_NAMESPACE.to_string(), k));
                    }
                    for k in tx_keys {
                        delete_blobs
                            .push((CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(), k));
                    }
                }
            }

            Ok(())
            })
        })
    })?;
    drop(live_work);

    // Check incoming public event addresses against live disclosure OUTSIDE staged.with_snapshot
    // to avoid self-deadlock on DeleteStrict staged SQLite's shared writer mutex.
    let mut after_ev = 0u64;
    let ev_items = 128.min(capacity.event_log_max_items.max(1));
    loop {
        let (page, has_more) =
            staged.read_sqlite_events_page(after_ev, page_budget(capacity), ev_items)?;
        for (seq, ev) in page {
            after_ev = seq;
            check_incoming_event_disclosure(ARCHIVE_STREAM_STAGE, &ev, policy, &live_disclosure)?;
        }
        if !has_more {
            break;
        }
    }

    // Collect disclosed live event IDs to replace via paged reads (zero full-RAM read_events).
    let mut after_live_ev = 0u64;
    let ev_items = 128.min(capacity.event_log_max_items.max(1));
    loop {
        let (page, has_more) = platform.storage().read_sqlite_events_page(
            after_live_ev,
            page_budget(capacity),
            ev_items,
        )?;
        for (seq, ev) in page {
            after_live_ev = seq;
            if event_matches_archive_scope(&ev, &scope)
                && !event_is_protected_owner(&ev)
                && live_disclosure.permits(&ev, policy)
            {
                delete_event_ids.push(ev.event_id);
            }
        }
        if !has_more {
            break;
        }
    }

    if !staged_rewrite.mutations.is_empty() {
        staged.commit(staged_rewrite)?;
    }
    drop(staged);

    let spec = ExactScopeSwapSpec {
        include_private,
        expected_generation,
        expected_subject_authority,
        delete_json: &delete_json,
        delete_blobs: &delete_blobs,
        delete_event_ids: &delete_event_ids,
        extra_derived_json: &extra_derived_json,
    };
    platform
        .storage()
        .replace_exact_scope_from_staged_sqlite_with_guard(
            &workspace.payload(),
            &spec,
            before_publish,
        )
        .map_err(|err| match err {
            Error::Conflict { message, .. } => Error::conflict(ARCHIVE_STREAM_STAGE, message),
            other => other,
        })?;
    Ok(report)
}
