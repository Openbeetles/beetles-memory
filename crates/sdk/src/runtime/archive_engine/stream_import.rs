//! Bounded `BMSCOPE\x02` streaming import & restore to new SQLite via `DeleteStrict` staging
//! and atomic `ATTACH`-based exact-address swap.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufReader;
use std::ops::ControlFlow;
use std::path::Path;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::ProceduralFeedbackJobV2;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::procedural_store::source_dependents::append_source_dependents_in_snapshot;
use crate::runtime::recall_store::index::CONVERSATION_RECALL_MANIFEST_NAMESPACE;
use crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE;
use crate::runtime::scoped_adapters::maintenance_hook::SdkDomainMaintenanceHook;
use crate::runtime::scoped_adapters::{current_unix_secs, ScopedStoragePlatform};
use crate::runtime::transcript_store::cursor::fresh_keyring;
use crate::runtime::transcript_store::keys::keyring_key;
use crate::storage::archive::mutation_receipt_included_in_archive;
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::{
    archive_blob_namespaces, lookup_blob_namespace, lookup_json_namespace, ArchiveDocumentPolicy,
    ScopedReplacePreservePolicy, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::sqlite::archive_swap::ExactScopeSwapSpec;
use crate::storage::transcript_index::is_derived_transcript_query_namespace;
use crate::storage::types::{MemoryStoreEvent, Mutation, Precondition, WriteBatch, WritePrivilege};
use crate::storage::MemoryStorage;

use super::closure_rebuild::validate_scoped_governed_closure;
use super::disclosure::{
    archive_event_is_disclosed, event_is_protected_owner, event_matches_archive_scope,
    json_document_is_protected_owner, ArchiveEventDisclosure,
};
use super::graph_and_manifest_rebuild::rebuild_disclosed_recall_manifest_closure;
use super::portable_ops::{collect_owned_blob_keys, is_mixed_root_namespace};
use super::projection::{
    project_subject_archive, reconcile_transcript_non_regression,
    validate_visual_archive_import_against_live,
};
use super::scope_ownership::{
    collect_scoped_json_addresses_in_snapshot, json_document_belongs_to_scope,
    validate_scoped_snapshot_ownership,
};
use super::staging::{validate_archive_destination_preflight, Staging};
use super::stream_export::page_budget;
use super::types::{
    empty_v37_snapshot, ArchiveDataRow, CleanArchiveStreamReport, ARCHIVE_STREAM_STAGE,
};
use super::wire;

fn check_progress(cb: &mut impl FnMut(u64) -> ControlFlow<()>, events: u64) -> Result<()> {
    if cb(events).is_break() {
        return Err(Error::config_code(ARCHIVE_STREAM_STAGE, "cancelled"));
    }
    Ok(())
}

pub(super) struct GovernedStreamReader {
    decoder: wire::Decoder<BufReader<File>>,
    pub scope: MemoryArchiveScope,
    pub policy: MemorySpacePrivateMaterialPolicy,
    pub document_media: Option<bool>,
}

impl GovernedStreamReader {
    pub(super) fn open(
        path: &Path,
        scope: &MemoryArchiveScope,
        policy: MemorySpacePrivateMaterialPolicy,
        limit: usize,
    ) -> Result<Self> {
        let file = File::open(path).map_err(|e| Error::io(ARCHIVE_STREAM_STAGE, e))?;
        let mut decoder = wire::Decoder::new(BufReader::new(file))?;
        let control = decoder.control(limit)?;
        scope.validate_exact_identity(&control.root.scope)?;
        if control.root.private_material_policy != policy
            || !control.snapshot.events.is_empty()
            || !control.snapshot.json.is_empty()
            || !control.snapshot.blobs.is_empty()
        {
            return Err(Error::config_code(
                ARCHIVE_STREAM_STAGE,
                "invalid_stream_control",
            ));
        }
        let document_media = if matches!(scope, MemoryArchiveScope::Subject { .. }) {
            let visual = decoder.document_policy()?;
            if visual && !policy.includes_private() {
                return Err(Error::config_code(
                    ARCHIVE_STREAM_STAGE,
                    "visual_media_requires_private_scope",
                ));
            }
            Some(visual)
        } else {
            None
        };
        Ok(Self {
            decoder,
            scope: scope.clone(),
            policy,
            document_media,
        })
    }

    fn next_document(&mut self, limit: usize) -> Result<Option<(ArchiveDataRow, usize)>> {
        match self.document_media {
            Some(visual) => {
                self.decoder
                    .next_document(visual, self.policy.includes_private(), limit)
            }
            None => Ok(None),
        }
    }

    fn next_event(&mut self, limit: usize) -> Result<Option<(MemoryStoreEvent, usize)>> {
        let Some(bytes) = self.decoder.next_event(limit)? else {
            return Ok(None);
        };
        let ev: MemoryStoreEvent = serde_json::from_slice(&bytes)
            .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
        ev.validate_current_schema(ARCHIVE_STREAM_STAGE)?;
        if !event_matches_archive_scope(&ev, &self.scope)
            || !ArchiveEventDisclosure::default().permits(&ev, self.policy)
        {
            return Err(Error::config_code(
                ARCHIVE_STREAM_STAGE,
                "event_outside_disclosure",
            ));
        }
        Ok(Some((ev, bytes.len())))
    }

    fn visit_events(
        &mut self,
        capacity: StoreCapacityBudget,
        mut append: impl FnMut(Vec<MemoryStoreEvent>) -> Result<()>,
        on_progress: &mut impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<CleanArchiveStreamReport> {
        let mut pending = Vec::new();
        let mut batch_bytes = 0usize;
        let mut received = 0u64;
        let byte_limit = page_budget(capacity);
        let event_limit = 128.min(capacity.event_log_max_items.max(1));
        let row_limit = capacity.snapshot_max_bytes.min(capacity.import_max_bytes);
        check_progress(on_progress, 0)?;
        while let Some((ev, len)) = self.next_event(row_limit)? {
            if !pending.is_empty()
                && (pending.len() >= event_limit || len > byte_limit.saturating_sub(batch_bytes))
            {
                append(std::mem::take(&mut pending))?;
                check_progress(on_progress, received)?;
                batch_bytes = 0;
            }
            batch_bytes = batch_bytes.saturating_add(len);
            pending.push(ev);
            received = received.saturating_add(1);
        }
        if !pending.is_empty() {
            append(pending)?;
        }
        check_progress(on_progress, received)?;
        Ok(self.decoder.report())
    }
}

fn load_into_staged_sqlite(
    source: &mut GovernedStreamReader,
    staging: &Staging,
    platform: &ScopedStoragePlatform,
    capacity: StoreCapacityBudget,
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
    let row_limit = capacity.snapshot_max_bytes.min(capacity.import_max_bytes);
    let mut batch_muts = Vec::new();
    let mut batch_bytes = 0usize;
    let mut tx_seq = 0u64;
    let flush_docs = |muts: &mut Vec<Mutation>, seq: &mut u64| -> Result<()> {
        if muts.is_empty() {
            return Ok(());
        }
        *seq += 1;
        let mut batch = WriteBatch::new(format!("stage_docs_{seq}"));
        batch.mutations = std::mem::take(muts);
        staged.commit(batch)?;
        Ok(())
    };
    while let Some((row, bytes)) = source.next_document(row_limit)? {
        if !batch_muts.is_empty()
            && (batch_muts.len() >= 128
                || bytes > page_budget(capacity).saturating_sub(batch_bytes))
        {
            flush_docs(&mut batch_muts, &mut tx_seq)?;
            batch_bytes = 0;
            check_progress(on_progress, 0)?;
        }
        batch_bytes = batch_bytes.saturating_add(bytes);
        match row {
            ArchiveDataRow::Json(doc) => batch_muts.push(Mutation::PutJson {
                namespace: doc.namespace,
                key: doc.key,
                value: doc.value,
            }),
            ArchiveDataRow::Blob(blob) => batch_muts.push(Mutation::PutBlob {
                namespace: blob.namespace,
                key: blob.key,
                bytes: blob.value,
            }),
        }
    }
    flush_docs(&mut batch_muts, &mut tx_seq)?;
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

fn validate_admitted_stream_snapshot(
    snapshot: &crate::storage::types::StoreSnapshot,
    scope: &MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if snapshot
        .json
        .contains_key(TRANSCRIPT_QUERY_KEYRING_NAMESPACE)
    {
        return Err(Error::config(
            ARCHIVE_STREAM_STAGE,
            "typed memory-space stream must not carry transcript cursor authority",
        ));
    }
    if snapshot
        .json
        .contains_key(crate::runtime::perception_store::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE)
    {
        return Err(Error::config(
            ARCHIVE_STREAM_STAGE,
            "a memory archive cannot install a live visual source authorization",
        ));
    }
    super::disclosure::validate_public_procedural_archive_boundary(snapshot)?;
    super::disclosure::ensure_archive_policy_boundary(snapshot, policy)?;
    super::types::governed_scope_archive_root_from_snapshot(snapshot, scope.clone(), policy)?;
    validate_scoped_snapshot_ownership(snapshot, scope, capacity)?;
    validate_scoped_governed_closure(snapshot, scope, capacity)?;
    Ok(())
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
/// Publishes the destination hard link only after footer, closure, and 6-domain verification pass.
pub(crate) fn restore_memory_space_stream_to_new_sqlite(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    destination: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<CleanArchiveStreamReport> {
    scope.validate()?;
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
    let mut reader =
        GovernedStreamReader::open(archive_path, &scope, policy, capacity.import_max_bytes)?;
    let staging = Staging::new(destination)?;
    let (staged, report) =
        load_into_staged_sqlite(&mut reader, &staging, platform, capacity, &mut on_progress)?;

    // Validate admission, blob owners, ownership & governed closure BEFORE installing
    // local-only derived roots (`procedural_source_dependents` and fresh transcript keyring).
    let raw_snap = staged.export_snapshot()?;
    validate_admitted_stream_snapshot(&raw_snap, &scope, policy, capacity)?;

    // Install fresh keyring & missing procedural source dependents inside the unpublished DB.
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
        let mut fake = WriteBatch::new("restore_source_deps");
        for ns in [
            crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        ] {
            for (k, v) in s.list_json_prefix(ns, "")? {
                fake.mutations.push(Mutation::PutJson {
                    namespace: ns.to_string(),
                    key: k,
                    value: v,
                });
            }
        }
        let mut dep_only = WriteBatch::new("restore_source_deps_apply");
        let before_len = fake.mutations.len();
        append_source_dependents_in_snapshot(
            s,
            platform.config().event_scope(),
            &mut fake,
            None,
            current_unix_secs(),
            capacity,
        )?;
        dep_only.mutations = fake.mutations.split_off(before_len);
        derived_batch.mutations.extend(dep_only.mutations);
        Ok(())
    })?;
    if !derived_batch.mutations.is_empty() {
        staged.commit(derived_batch)?;
    }

    let hook = SdkDomainMaintenanceHook::from_runtime_budget(budget);
    verify_staged_domains(&staged, &hook)?;
    drop(staged);
    staging.seal_database()?;
    staging.publish()?;
    Ok(report)
}

/// Imports a `BMSCOPE\x02` stream atomically into a mounted SQLite store via a private
/// same-volume `DeleteStrict` staging DB and `ATTACH`-based exact-address swap.
pub(crate) fn import_memory_space_stream(
    platform: &ScopedStoragePlatform,
    scope: MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
    archive_path: &Path,
    runtime_budget: Option<&RuntimeBudgetReport>,
    mut on_progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<CleanArchiveStreamReport> {
    scope.validate()?;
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
    let limit = capacity.import_max_bytes.min(capacity.snapshot_max_bytes);
    let mut reader = GovernedStreamReader::open(archive_path, &scope, policy, limit)?;
    let workspace = Staging::beside(&live_path)?;
    let (staged, report) = load_into_staged_sqlite(
        &mut reader,
        &workspace,
        platform,
        capacity,
        &mut on_progress,
    )?;

    let include_private = policy.includes_private();
    let mut staged_snap = staged.export_snapshot()?;
    validate_admitted_stream_snapshot(&staged_snap, &scope, policy, capacity)?;

    let mut delete_json = Vec::<(String, String)>::new();
    let mut delete_blobs = Vec::<(String, String)>::new();
    let mut delete_event_ids = Vec::<String>::new();
    let mut extra_derived_json = Vec::<(String, String, Value)>::new();
    let mut staged_rewrite = WriteBatch::new("staged_reconcile_rewrite");

    platform.storage().with_snapshot(|live_snap| {
        if live_snap.generation()? != expected_generation {
            return Err(Error::conflict_code(
                ARCHIVE_STREAM_STAGE,
                "archive_import_concurrent_generation_conflict",
            ));
        }
        let live_docs = if scope.mounted_subject_id().is_some() {
            collect_scoped_json_addresses_in_snapshot(live_snap, &scope, true, capacity)?
        } else {
            BTreeMap::new()
        };

        // Preserve identical local taints; reject differing incoming taint.
        if let Some(inc_taints) = staged_snap.json.get_mut(PERCEPTION_TURN_TAINT_NAMESPACE) {
            let mut drop_keys = Vec::new();
            for (k, v) in inc_taints.iter() {
                if let Some(live_val) =
                    live_docs.get(&(PERCEPTION_TURN_TAINT_NAMESPACE.to_string(), k.clone()))
                {
                    if live_val != v {
                        return Err(Error::conflict(
                            ARCHIVE_STREAM_STAGE,
                            format!("incoming perception taint conflicts with local taint {k}"),
                        ));
                    }
                    drop_keys.push(k.clone());
                }
            }
            for k in drop_keys {
                inc_taints.remove(&k);
                staged_rewrite.mutations.push(Mutation::DeleteJsonIfPresent {
                    namespace: PERCEPTION_TURN_TAINT_NAMESPACE.to_string(),
                    key: k,
                });
            }
        }

        // Reconcile settled transcript turns & visual live-authority fence.
        if scope.mounted_subject_id().is_some() {
            let live_turns: BTreeMap<String, Value> = live_docs
                .iter()
                .filter(|((ns, _), _)| ns == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .map(|((_, k), v)| (k.clone(), v.clone()))
                .collect();
            let live_jobs: Vec<ProceduralFeedbackJobV2> = live_snap
                .list_json_prefix(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, "")?
                .into_iter()
                .map(|(_, v)| {
                    bm_core::compact_runtime::json::from_value(v)
                        .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut inc_turns = staged_snap
                .json
                .get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
                .cloned()
                .unwrap_or_default();
            let rebound =
                reconcile_transcript_non_regression(&scope, &live_turns, &live_jobs, &mut inc_turns)?;
            if rebound {
                let before_staged_json = staged_snap.json.clone();
                if inc_turns.is_empty() {
                    staged_snap.json.remove(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE);
                } else {
                    staged_snap
                        .json
                        .insert(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(), inc_turns);
                }
                rebuild_disclosed_recall_manifest_closure(&mut staged_snap)?;
                for (ns, old_map) in &before_staged_json {
                    for k in old_map.keys() {
                        if staged_snap.json.get(ns).and_then(|m| m.get(k)).is_none() {
                            staged_rewrite.mutations.push(Mutation::DeleteJsonIfPresent {
                                namespace: ns.clone(),
                                key: k.clone(),
                            });
                        }
                    }
                }
                for (ns, map) in &staged_snap.json {
                    for (k, v) in map {
                        let unchanged = before_staged_json
                            .get(ns)
                            .and_then(|m| m.get(k))
                            .is_some_and(|old| old == v);
                        if !unchanged {
                            staged_rewrite.mutations.push(Mutation::PutJson {
                                namespace: ns.clone(),
                                key: k.clone(),
                                value: v.clone(),
                            });
                        }
                    }
                }
            }
            let empty_map = BTreeMap::new();
            let episodes = staged_snap
                .json
                .get(PERCEPTION_EPISODE_NAMESPACE)
                .unwrap_or(&empty_map);
            let hist_auths = staged_snap
                .json
                .get(PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE)
                .unwrap_or(&empty_map);
            validate_visual_archive_import_against_live(&scope, episodes, hist_auths, |ns, k| {
                live_snap.get_json(ns, k)
            })?;
        }

        // Preserve live mixed native roots when importing ExcludePrivate.
        let mut preserve_mixed = BTreeSet::<(String, String)>::new();
        if !include_private && scope.mounted_subject_id().is_some() {
            let mut live_pub = empty_v37_snapshot();
            for ((ns, k), v) in &live_docs {
                if !json_document_is_protected_owner(ns, v)?
                    && ns != TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                    && ns != crate::runtime::perception_store::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                {
                    live_pub
                        .json
                        .entry(ns.clone())
                        .or_default()
                        .insert(k.clone(), v.clone());
                }
            }
            let _ = project_subject_archive(
                &mut live_pub,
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
                let projected = live_pub.json.get(ns).and_then(|m| m.get(k));
                if projected != Some(live_val) {
                    let inc_val = staged_snap.json.get(ns).and_then(|m| m.get(k));
                    if inc_val != projected {
                        return Err(Error::conflict(
                            ARCHIVE_STREAM_STAGE,
                            format!("public archive conflicts with live mixed root {ns}/{k}"),
                        ));
                    }
                    preserve_mixed.insert((ns.clone(), k.clone()));
                    staged_rewrite.mutations.push(Mutation::DeleteJsonIfPresent {
                        namespace: ns.clone(),
                        key: k.clone(),
                    });
                }
            }
        }

        // Compute exact delete_json for replaceable scoped keys.
        for ((ns, k), v) in &live_docs {
            if preserve_mixed.contains(&(ns.clone(), k.clone())) {
                continue;
            }
            let Some(spec) = lookup_json_namespace(ns) else {
                continue;
            };
            if !spec.archive_policy.is_archive_eligible()
                || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
                || (spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted
                    && !staged_snap.json.contains_key(ns))
                || (!include_private && spec.archive_policy.requires_private_archive())
            {
                continue;
            }
            if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
                && !mutation_receipt_included_in_archive(v, include_private)?
            {
                continue;
            }
            if json_document_belongs_to_scope(ns, k, v, &scope) {
                delete_json.push((ns.clone(), k.clone()));
            }
        }

        // Compute extra_derived_json (fresh keyring when private+recall manifest; source dependents).
        if include_private
            && staged_snap.json.keys().any(|ns| {
                ns == CONVERSATION_RECALL_MANIFEST_NAMESPACE
                    || is_derived_transcript_query_namespace(ns)
            })
        {
            let ring = fresh_keyring(scope.memory_space_id(), current_unix_secs())?;
            let val = bm_core::compact_runtime::json::to_value(ring)
                .map_err(|e| Error::config(ARCHIVE_STREAM_STAGE, e.to_string()))?;
            extra_derived_json.push((
                TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                keyring_key(scope.memory_space_id()),
                val,
            ));
        }

        let mut dep_batch = WriteBatch::new("stream_source_deps");
        for (ns, k) in &delete_json {
            dep_batch.mutations.push(Mutation::DeleteJsonIfPresent {
                namespace: ns.clone(),
                key: k.clone(),
            });
        }
        for (ns, map) in &staged_snap.json {
            for (k, v) in map {
                if !preserve_mixed.contains(&(ns.clone(), k.clone())) {
                    dep_batch.mutations.push(Mutation::PutJson {
                        namespace: ns.clone(),
                        key: k.clone(),
                        value: v.clone(),
                    });
                }
            }
        }
        let orig_len = dep_batch.mutations.len();
        append_source_dependents_in_snapshot(
            live_snap,
            platform.config().event_scope(),
            &mut dep_batch,
            None,
            current_unix_secs(),
            capacity,
        )?;
        for pre in &dep_batch.preconditions {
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
        for m in dep_batch.mutations.into_iter().skip(orig_len) {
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
                _ => {
                    return Err(Error::config_code(
                        ARCHIVE_STREAM_STAGE,
                        "unexpected_derived_mutation_in_stream_import",
                    ));
                }
            }
        }

        // Delete only blobs owned by live_docs so sibling subjects' blobs stay intact.
        if scope.mounted_subject_id().is_some() {
            let owned_blobs = collect_owned_blob_keys(&live_docs, &scope, include_private)?;
            for ns in archive_blob_namespaces() {
                if !include_private
                    && lookup_blob_namespace(ns)
                        .is_some_and(|s| s.archive_policy.requires_private_archive())
                {
                    continue;
                }
                if let Some(keys) = owned_blobs.get(ns) {
                    for k in keys {
                        delete_blobs.push((ns.to_string(), k.clone()));
                    }
                }
            }
        }

        for ev in live_snap.read_events()? {
            if event_matches_archive_scope(&ev, &scope)
                && !event_is_protected_owner(&ev)
                && archive_event_is_disclosed(&ev, policy, false)
            {
                delete_event_ids.push(ev.event_id);
            }
        }
        Ok(())
    })?;

    if !staged_rewrite.mutations.is_empty() {
        staged.commit(staged_rewrite)?;
    }
    drop(staged);

    let spec = ExactScopeSwapSpec {
        include_private,
        expected_generation,
        delete_json: &delete_json,
        delete_blobs: &delete_blobs,
        delete_event_ids: &delete_event_ids,
        extra_derived_json: &extra_derived_json,
    };
    platform
        .storage()
        .replace_exact_scope_from_staged_sqlite(&workspace.payload(), &spec)
        .map_err(|err| match err {
            Error::Conflict { message, .. } => Error::conflict(ARCHIVE_STREAM_STAGE, message),
            other => other,
        })?;
    Ok(report)
}
