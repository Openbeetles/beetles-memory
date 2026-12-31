//! Bounded 64-row paged cursor scanning and `DeleteStrict` SQLite work staging for
//! `BMSCOPE\x02` streaming export and mounted streaming import.
//!
//! Deadlock invariant: never call `.commit(...)` on a `MemoryStorage` inside that same
//! instance's `.with_snapshot(...)` closure. Always read from `live` into a separate
//! `work` instance, or exit `work.with_snapshot(...)` before committing back to `work`.

use bm_core::Result;
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;

#[cfg(feature = "sqlite-store")]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "sqlite-store")]
use std::path::Path;

#[cfg(feature = "sqlite-store")]
use bm_core::budget::RuntimeBudgetReport;
#[cfg(feature = "sqlite-store")]
use bm_core::memory::TranscriptTurnHeader;
#[cfg(feature = "sqlite-store")]
use bm_core::Error;

#[cfg(feature = "sqlite-store")]
use crate::ops::MemoryArchiveScope;
#[cfg(feature = "sqlite-store")]
use crate::runtime::perception_store::{
    project_perception_semantic_archive_doc, rebuild_perception_archive_roots,
    scoped_visual_media_owners, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};
#[cfg(feature = "sqlite-store")]
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
#[cfg(feature = "sqlite-store")]
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
#[cfg(feature = "sqlite-store")]
use crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners;
#[cfg(feature = "sqlite-store")]
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
#[cfg(feature = "sqlite-store")]
use crate::storage::error::SqliteJournalMode;
#[cfg(feature = "sqlite-store")]
use crate::storage::schema::{
    archive_json_namespaces, lookup_json_namespace, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
#[cfg(feature = "sqlite-store")]
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
#[cfg(feature = "sqlite-store")]
use crate::storage::types::{
    MemoryStoreEvent, Mutation, StoreSnapshot, WriteBatch, WritePrivilege,
};
#[cfg(feature = "sqlite-store")]
use crate::storage::MemoryStorage;

#[cfg(feature = "sqlite-store")]
use super::disclosure::{
    json_document_is_protected_owner, public_procedural_turn_header_projection,
    snapshot_doc_requires_private_export, ArchiveEventDisclosure,
};
#[cfg(feature = "sqlite-store")]
use super::doc_scope_match::json_document_belongs_to_scope;
#[cfg(feature = "sqlite-store")]
use super::projection::project_subject_archive_with_blob_fallback;
#[cfg(feature = "sqlite-store")]
use super::scope_ownership::{expand_one_doc_dependencies, root_addresses_for_scope};
#[cfg(feature = "sqlite-store")]
use super::snapshot_verify::validate_scoped_governed_closure_in_snapshot;
#[cfg(feature = "sqlite-store")]
use super::staging::Staging;
#[cfg(feature = "sqlite-store")]
use super::types::{empty_v37_snapshot, ARCHIVE_STREAM_STAGE};

/// Fixed cursor page size matching the bounded streaming memory contract.
pub(crate) const ARCHIVE_SCAN_PAGE_SIZE: usize = 64;
#[cfg(feature = "sqlite-store")]
pub(super) const EXPORT_WORK_DB_FILE: &str = "export-work.sqlite3";
#[cfg(feature = "sqlite-store")]
pub(super) const LIVE_RECONCILE_DB_FILE: &str = "live-reconcile.sqlite3";

/// Iterates every `(key, value)` in `namespace` using bounded 64-row key windows and batch reads.
pub(crate) fn visit_json_namespace_paged(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    mut visit: impl FnMut(&str, &Value) -> Result<()>,
) -> Result<()> {
    let mut after: Option<String> = None;
    loop {
        let keys = snap.list_json_keys_prefix_window(
            namespace,
            "",
            after.as_deref(),
            ARCHIVE_SCAN_PAGE_SIZE,
        )?;
        if keys.is_empty() {
            break;
        }
        let last = keys.last().cloned();
        let batch = snap.get_json_batch(namespace, &keys)?;
        for key in &keys {
            if let Some(value) = batch.get(key) {
                visit(key, value)?;
            }
        }
        if keys.len() < ARCHIVE_SCAN_PAGE_SIZE {
            break;
        }
        after = last;
    }
    Ok(())
}

#[cfg(feature = "sqlite-store")]
pub(crate) fn open_staging_work_sqlite(
    workspace: &Path,
    file_name: &str,
    platform: &ScopedStoragePlatform,
) -> Result<MemoryStorage> {
    let cfg = {
        #[cfg(feature = "nonproduction-replay-harness")]
        let mut cfg =
            StoreBackendConfig::sqlite(workspace.join(file_name), platform.config().profile())?
                .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict)
                .with_event_scope(platform.config().event_scope().clone());
        #[cfg(not(feature = "nonproduction-replay-harness"))]
        let cfg =
            StoreBackendConfig::sqlite(workspace.join(file_name), platform.config().profile())?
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
    MemoryStorage::open(cfg)
}

#[cfg(feature = "sqlite-store")]
#[derive(Default)]
pub(crate) struct StagedScopeSummary {
    pub(crate) namespaces: BTreeSet<String>,
    pub(crate) has_open_turns: bool,
    pub(crate) procedural_redacted: bool,
}

#[cfg(feature = "sqlite-store")]
fn flush_work_batch(
    work: &MemoryStorage,
    tx_seq: &mut u64,
    muts: &mut Vec<Mutation>,
) -> Result<()> {
    if muts.is_empty() {
        return Ok(());
    }
    *tx_seq += 1;
    let mut batch = WriteBatch::new(format!("work_stage_{tx_seq}"))
        .with_privilege(WritePrivilege::ArchiveImport);
    batch.mutations = std::mem::take(muts);
    work.commit(batch)?;
    Ok(())
}

/// Copies only `scope`-owned JSON rows from `live` into the separate `DeleteStrict` `work` DB
/// in bounded 64-row pages, verifying `expected_generation` and expanding dependencies without
/// ever holding the full database or calling `.commit()` inside the same DB's `.with_snapshot()`.
#[cfg(feature = "sqlite-store")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_scoped_json_into_work_sqlite(
    live: &MemoryStorage,
    work: &MemoryStorage,
    scope: &MemoryArchiveScope,
    include_private: bool,
    export_filter: Option<bool>,
    expected_generation: u64,
    capacity: StoreCapacityBudget,
) -> Result<StagedScopeSummary> {
    let mut staged_keys = BTreeSet::<(String, String)>::new();
    let mut frontier = Vec::<(String, String)>::new();
    let mut summary = StagedScopeSummary::default();
    let mut tx_seq = 0u64;

    let stage_row = |ns: &str,
                     k: &str,
                     mut v: Value,
                     tx_seq: &mut u64,
                     muts: &mut Vec<Mutation>,
                     staged: &mut BTreeSet<(String, String)>,
                     next_frontier: &mut Vec<(String, String)>,
                     sum: &mut StagedScopeSummary|
     -> Result<()> {
        if let Some(include_visual_media) = export_filter {
            if ns == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                || ns == TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                || json_document_is_protected_owner(ns, &v)?
            {
                return Ok(());
            }
            if !include_visual_media {
                if let Some(semantic) = project_perception_semantic_archive_doc(ns, k, &v)? {
                    v = semantic;
                }
            }
            if ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                let header: TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(&v).map_err(|_| {
                        Error::config(ARCHIVE_STREAM_STAGE, "invalid transcript archive record")
                    })?;
                if header.turn_phase.is_open() {
                    sum.has_open_turns = true;
                }
                let projected = public_procedural_turn_header_projection(&header);
                if projected != header {
                    sum.procedural_redacted = true;
                }
            }
        }
        if !staged.insert((ns.to_string(), k.to_string())) {
            return Ok(());
        }
        sum.namespaces.insert(ns.to_string());
        next_frontier.push((ns.to_string(), k.to_string()));
        muts.push(Mutation::PutJson {
            namespace: ns.to_string(),
            key: k.to_string(),
            value: v,
        });
        if muts.len() >= ARCHIVE_SCAN_PAGE_SIZE {
            flush_work_batch(work, tx_seq, muts)?;
        }
        Ok(())
    };

    // Pass 1: paged scan of live DB into separate `work` DB.
    let mut pending = Vec::new();
    live.with_snapshot(|live_snap| {
        if live_snap.generation()? != expected_generation {
            return Err(Error::conflict(
                ARCHIVE_STREAM_STAGE,
                "source changed during archive staging",
            ));
        }
        for ns in archive_json_namespaces() {
            let Some(spec) = lookup_json_namespace(ns) else {
                continue;
            };
            if !include_private && spec.archive_policy.is_private_only_namespace() {
                continue;
            }
            visit_json_namespace_paged(live_snap, ns, |k, v| {
                if !include_private
                    && spec.archive_policy.is_per_document_privacy()
                    && snapshot_doc_requires_private_export(ns, v)
                {
                    return Ok(());
                }
                if json_document_belongs_to_scope(ns, k, v, scope) {
                    stage_row(
                        ns,
                        k,
                        v.clone(),
                        &mut tx_seq,
                        &mut pending,
                        &mut staged_keys,
                        &mut frontier,
                        &mut summary,
                    )?;
                }
                Ok(())
            })?;
        }
        for (ns, k) in root_addresses_for_scope(scope)? {
            if staged_keys.contains(&(ns.clone(), k.clone())) {
                continue;
            }
            if let Some(v) = live_snap.get_json(&ns, &k)? {
                stage_row(
                    &ns,
                    &k,
                    v,
                    &mut tx_seq,
                    &mut pending,
                    &mut staged_keys,
                    &mut frontier,
                    &mut summary,
                )?;
            }
        }
        Ok(())
    })?;
    flush_work_batch(work, &mut tx_seq, &mut pending)?;

    // Pass 2: fixed-point dependency expansion. Reads `work` in one snapshot, exits before
    // fetching missing dependencies from `live` and committing them to `work`.
    while !frontier.is_empty() {
        let mut next_deps = BTreeSet::<(String, String)>::new();
        let current_frontier = std::mem::take(&mut frontier);
        work.with_snapshot(|work_snap| {
            for chunk in current_frontier.chunks(ARCHIVE_SCAN_PAGE_SIZE) {
                for (ns, k) in chunk {
                    if let Some(v) = work_snap.get_json(ns, k)? {
                        expand_one_doc_dependencies(
                            ns,
                            k,
                            &v,
                            scope,
                            capacity.kv_max_entries,
                            &mut next_deps,
                        )?;
                    }
                }
            }
            Ok(())
        })?;
        let missing: Vec<(String, String)> = next_deps
            .into_iter()
            .filter(|addr| !staged_keys.contains(addr))
            .collect();
        if missing.is_empty() {
            break;
        }
        live.with_snapshot(|live_snap| {
            if live_snap.generation()? != expected_generation {
                return Err(Error::conflict(
                    ARCHIVE_STREAM_STAGE,
                    "source changed during archive dependency expansion",
                ));
            }
            for (ns, k) in &missing {
                let Some(spec) = lookup_json_namespace(ns) else {
                    continue;
                };
                if !spec.archive_policy.is_archive_eligible()
                    || (!include_private && spec.archive_policy.is_private_only_namespace())
                {
                    continue;
                }
                if let Some(v) = live_snap.get_json(ns, k)? {
                    if !include_private
                        && spec.archive_policy.is_per_document_privacy()
                        && snapshot_doc_requires_private_export(ns, &v)
                    {
                        continue;
                    }
                    stage_row(
                        ns,
                        k,
                        v,
                        &mut tx_seq,
                        &mut pending,
                        &mut staged_keys,
                        &mut frontier,
                        &mut summary,
                    )?;
                }
            }
            Ok(())
        })?;
        flush_work_batch(work, &mut tx_seq, &mut pending)?;
    }

    Ok(summary)
}

#[cfg(feature = "sqlite-store")]
struct BlobFallbackSnapshot<'a> {
    primary: &'a dyn StorageSnapshot,
    blob_fallback: &'a dyn StorageSnapshot,
    allowed_blobs: &'a BTreeSet<(String, String)>,
}

#[cfg(feature = "sqlite-store")]
impl StorageSnapshot for BlobFallbackSnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.primary.get_json(namespace, key)
    }
    fn get_json_batch(&self, namespace: &str, keys: &[String]) -> Result<BTreeMap<String, Value>> {
        self.primary.get_json_batch(namespace, keys)
    }
    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        self.primary.list_json_prefix(namespace, prefix)
    }
    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.primary
            .list_json_range(namespace, start_inclusive, end_inclusive)
    }
    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.primary
            .list_json_keys_prefix_window(namespace, prefix, after_key, limit)
    }
    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        self.primary.count_json_prefix(namespace, prefix)
    }
    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, bm_core::memory::ConversationCatalogHead)>> {
        self.primary.query_catalog_window(query)
    }
    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        self.primary.query_message_index_window(query)
    }
    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        if self
            .allowed_blobs
            .contains(&(namespace.to_string(), key.to_string()))
        {
            return self.blob_fallback.get_blob(namespace, key);
        }
        Ok(None)
    }
    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        Ok(self
            .allowed_blobs
            .iter()
            .filter(|(ns, k)| ns == namespace && k.starts_with(prefix))
            .map(|(_, k)| k.clone())
            .collect())
    }
    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        Ok(Vec::new())
    }
    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        self.primary.export_snapshot()
    }
    fn generation(&self) -> Result<u64> {
        self.primary.generation()
    }
}

/// Collects owned visual media and transcript blob keys from a scoped snapshot using
/// bounded 64-row pages, preserving 1:1 perception root validation and duplicate detection.
#[cfg(feature = "sqlite-store")]
pub(crate) fn collect_scoped_blob_keys_from_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    include_visual_media: bool,
    include_transcript_blobs: bool,
) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    let mut media_keys = BTreeSet::<String>::new();
    let mut transcript_blob_keys = BTreeSet::<String>::new();
    if scope.mounted_subject_id().is_none() {
        return Ok((media_keys, transcript_blob_keys));
    }
    if include_visual_media {
        let mut perception_docs = Vec::<(&'static str, String, Value)>::new();
        for ns in [
            PERCEPTION_EPISODE_NAMESPACE,
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        ] {
            visit_json_namespace_paged(snap, ns, |k, v| {
                perception_docs.push((ns, k.to_string(), v.clone()));
                Ok(())
            })?;
        }
        if !perception_docs.is_empty() {
            let refs: Vec<(&str, &str, &Value)> = perception_docs
                .iter()
                .map(|(ns, k, v)| (*ns, k.as_str(), v))
                .collect();
            media_keys = scoped_visual_media_owners(
                scope.memory_space_id(),
                scope.mounted_subject_id(),
                &refs,
            )?
            .into_keys()
            .collect();
        }
    }
    if include_transcript_blobs {
        visit_json_namespace_paged(snap, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, |k, v| {
            let one = BTreeMap::from([(k.to_string(), v.clone())]);
            for tk in scoped_transcript_blob_owners(&one)?.into_keys() {
                if !transcript_blob_keys.insert(tk) {
                    return Err(Error::config_code(
                        "conversation_transcript_keys",
                        "duplicate_conversation_transcript_blob_owner",
                    ));
                }
            }
            Ok(())
        })?;
    }
    Ok((media_keys, transcript_blob_keys))
}

/// Stages and validates a `Subject` archive inside a temporary `DeleteStrict` work SQLite DB
/// in `staging.workspace()`, returning the work DB, event disclosure, and namespaces to emit.
#[cfg(feature = "sqlite-store")]
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_subject_export_work_sqlite(
    platform: &ScopedStoragePlatform,
    staging: &Staging,
    scope: &MemoryArchiveScope,
    include_private: bool,
    visual: bool,
    source_gen: u64,
    capacity: StoreCapacityBudget,
    budget: &RuntimeBudgetReport,
) -> Result<(MemoryStorage, ArchiveEventDisclosure, BTreeSet<String>)> {
    let work = open_staging_work_sqlite(staging.workspace(), EXPORT_WORK_DB_FILE, platform)?;
    let summary = stage_scoped_json_into_work_sqlite(
        platform.storage(),
        &work,
        scope,
        true,
        Some(visual),
        source_gen,
        capacity,
    )?;

    let (disclosure, emit_namespaces) =
        if include_private && !summary.has_open_turns && !summary.procedural_redacted {
            if summary.namespaces.contains(PERCEPTION_EPISODE_NAMESPACE)
                || summary
                    .namespaces
                    .contains(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE)
            {
                let mut mini = empty_v37_snapshot();
                work.with_snapshot(|ws| {
                    for ns in [
                        PERCEPTION_EPISODE_NAMESPACE,
                        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    ] {
                        visit_json_namespace_paged(ws, ns, |k, v| {
                            mini.json
                                .entry(ns.to_string())
                                .or_default()
                                .insert(k.to_string(), v.clone());
                            Ok(())
                        })?;
                    }
                    Ok(())
                })?;
                rebuild_perception_archive_roots(&mut mini)?;
                if let Some(rebuilt_roots) = mini.json.get(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE) {
                    let mut rewrite = WriteBatch::new("export_work_perception_roots");
                    for (k, v) in rebuilt_roots {
                        rewrite.mutations.push(Mutation::PutJson {
                            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.to_string(),
                            key: k.clone(),
                            value: v.clone(),
                        });
                    }
                    if !rewrite.mutations.is_empty() {
                        work.commit(rewrite)?;
                    }
                }
            }
            let mut allowed_blobs = BTreeSet::<(String, String)>::new();
            work.with_snapshot(|ws| {
                let (media_keys, tx_keys) =
                    collect_scoped_blob_keys_from_snapshot(ws, scope, visual, true)?;
                for mk in media_keys {
                    allowed_blobs.insert((PERCEPTION_MEDIA_NAMESPACE.to_string(), mk));
                }
                for tk in tx_keys {
                    allowed_blobs.insert((CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(), tk));
                }
                Ok(())
            })?;
            work.with_snapshot(|ws| {
                platform.storage().with_snapshot(|live_snap| {
                    if live_snap.generation()? != source_gen {
                        return Err(Error::conflict(
                            ARCHIVE_STREAM_STAGE,
                            "source changed during archive export",
                        ));
                    }
                    let view = BlobFallbackSnapshot {
                        primary: ws,
                        blob_fallback: live_snap,
                        allowed_blobs: &allowed_blobs,
                    };
                    validate_scoped_governed_closure_in_snapshot(&view, scope, capacity)
                })
            })?;
            (ArchiveEventDisclosure::default(), summary.namespaces)
        } else {
            // Projection path (ExcludePrivate, open-turn scrub, or procedural turn redaction):
            // load ONLY target-subject rows from `work` (sibling subjects are never read into RAM),
            // project, then rewrite `work` so wire emission stays strictly 64-row paged.
            let mut snap = empty_v37_snapshot();
            work.with_snapshot(|ws| {
                for ns in &summary.namespaces {
                    visit_json_namespace_paged(ws, ns, |k, v| {
                        snap.json
                            .entry(ns.clone())
                            .or_default()
                            .insert(k.to_string(), v.clone());
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            let disc = platform.storage().with_snapshot(|live_snap| {
                if live_snap.generation()? != source_gen {
                    return Err(Error::conflict(
                        ARCHIVE_STREAM_STAGE,
                        "source changed during archive export",
                    ));
                }
                let (_, disc) = project_subject_archive_with_blob_fallback(
                    &mut snap,
                    Some(live_snap),
                    scope,
                    include_private,
                    visual,
                    capacity,
                    budget
                        .governed_state_budget
                        .max_retained_long_term_revisions_per_owner,
                )?;
                Ok(disc)
            })?;
            let mut projected_nss = BTreeSet::new();
            let mut tx_seq = 0u64;
            let mut rewrite = Vec::new();
            // Clear old rows in `work` and write projected rows in 64-row batches.
            let mut clear_keys = Vec::new();
            work.with_snapshot(|ws| {
                for ns in &summary.namespaces {
                    visit_json_namespace_paged(ws, ns, |k, _| {
                        clear_keys.push((ns.clone(), k.to_string()));
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            for (ns, k) in clear_keys {
                rewrite.push(Mutation::DeleteJsonIfPresent {
                    namespace: ns,
                    key: k,
                });
                if rewrite.len() >= ARCHIVE_SCAN_PAGE_SIZE {
                    flush_work_batch(&work, &mut tx_seq, &mut rewrite)?;
                }
            }
            flush_work_batch(&work, &mut tx_seq, &mut rewrite)?;
            for (ns, map) in snap.json {
                if !map.is_empty() {
                    projected_nss.insert(ns.clone());
                }
                for (k, v) in map {
                    rewrite.push(Mutation::PutJson {
                        namespace: ns.clone(),
                        key: k,
                        value: v,
                    });
                    if rewrite.len() >= ARCHIVE_SCAN_PAGE_SIZE {
                        flush_work_batch(&work, &mut tx_seq, &mut rewrite)?;
                    }
                }
            }
            flush_work_batch(&work, &mut tx_seq, &mut rewrite)?;
            (disc, projected_nss)
        };

    Ok((work, disclosure, emit_namespaces))
}
