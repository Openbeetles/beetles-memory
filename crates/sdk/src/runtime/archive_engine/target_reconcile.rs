//! Unified live-target preservation, `ExcludePrivate` event disclosure checks,
//! and procedural `source_dependents` planning for portable and streaming imports.

use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "sqlite-store")]
use bm_core::memory::ProceduralFeedbackJobV2;
use bm_core::memory::ProceduralSourceDependentsRootV1;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE;
#[cfg(feature = "sqlite-store")]
use crate::runtime::perception_store::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::procedural_store::source_dependents::append_source_dependents_in_snapshot;
use crate::runtime::procedural_store::source_dependents_verify::private_restore_root_in_snapshot;
use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
#[cfg(feature = "sqlite-store")]
use crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE;
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
};
use crate::storage::archive::mutation_receipt_included_in_archive;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
#[cfg(feature = "sqlite-store")]
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::schema::{
    lookup_json_namespace, ArchiveDocumentPolicy, ScopedReplacePreservePolicy,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};

use super::disclosure::{
    json_document_is_protected_owner, snapshot_doc_requires_private_export, ArchiveEventDisclosure,
};
use super::projection::project_subject_archive;
use super::types::empty_v37_snapshot;

pub(crate) struct LiveTargetPlan {
    /// Live keys preserved untouched (never deleted, never overwritten).
    pub(crate) preserve_live_keys: BTreeSet<(String, String)>,
    /// Live keys that are replaced or deleted by the import.
    pub(crate) delete_json: Vec<(String, String)>,
    /// Live target's public-projection disclosure for `ExcludePrivate` event retention/checks.
    pub(crate) live_disclosure: ArchiveEventDisclosure,
}

/// General live-target classification replacing the 4-namespace mixed-root allowlist.
///
/// On `ExcludePrivate`, projects the live target's own public closure once and preserves
/// every private document, every hidden-owner document dropped by projection, and every
/// mixed/shared document whose live value differs from its public projection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_live_target_preservation(
    stage: &'static str,
    live_docs: &BTreeMap<(String, String), Value>,
    incoming_lookup: impl Fn(&str, &str) -> Result<Option<Value>>,
    incoming_has_namespace: impl Fn(&str) -> Result<bool>,
    scope: &MemoryArchiveScope,
    include_private: bool,
    capacity: StoreCapacityBudget,
    max_retained_ltm_revisions: usize,
) -> Result<(LiveTargetPlan, BTreeSet<(String, String)>)> {
    let mut skip_incoming_keys = BTreeSet::<(String, String)>::new();
    let mut preserve_live_keys = BTreeSet::<(String, String)>::new();
    let mut delete_json = Vec::<(String, String)>::new();

    let live_pub_and_disclosure = if !include_private && scope.mounted_subject_id().is_some() {
        let mut live_pub = empty_v37_snapshot();
        for ((ns, k), v) in live_docs {
            if !json_document_is_protected_owner(ns, v)?
                && ns != TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                && ns != PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
            {
                live_pub
                    .json
                    .entry(ns.clone())
                    .or_default()
                    .insert(k.clone(), v.clone());
            }
        }
        let (_, disc) = project_subject_archive(
            &mut live_pub,
            scope,
            false,
            false,
            capacity,
            max_retained_ltm_revisions,
        )?;
        Some((live_pub, disc))
    } else {
        None
    };

    for ((ns, k), live_val) in live_docs {
        let Some(spec) = lookup_json_namespace(ns) else {
            continue;
        };
        if !spec.archive_policy.is_archive_eligible()
            || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
            || (spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted
                && !incoming_has_namespace(ns)?)
            || (!include_private && spec.archive_policy.is_private_only_namespace())
        {
            preserve_live_keys.insert((ns.clone(), k.clone()));
            continue;
        }
        if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
            && !mutation_receipt_included_in_archive(live_val, include_private)?
        {
            preserve_live_keys.insert((ns.clone(), k.clone()));
            continue;
        }
        if !include_private
            && spec.archive_policy.is_per_document_privacy()
            && snapshot_doc_requires_private_export(ns, live_val)
        {
            preserve_live_keys.insert((ns.clone(), k.clone()));
            continue;
        }
        if let Some((live_pub, _)) = &live_pub_and_disclosure {
            let projected = live_pub.json.get(ns).and_then(|m| m.get(k));
            match projected {
                None => {
                    if incoming_lookup(ns, k)?.is_some() {
                        return Err(Error::conflict(
                            stage,
                            format!("public archive conflicts with hidden local document {ns}/{k}"),
                        ));
                    }
                    preserve_live_keys.insert((ns.clone(), k.clone()));
                    continue;
                }
                Some(proj_val) if proj_val != live_val => {
                    let inc_val = incoming_lookup(ns, k)?;
                    if inc_val.as_ref() != Some(proj_val) {
                        return Err(Error::conflict(
                            stage,
                            format!("public archive conflicts with live mixed root {ns}/{k}"),
                        ));
                    }
                    preserve_live_keys.insert((ns.clone(), k.clone()));
                    skip_incoming_keys.insert((ns.clone(), k.clone()));
                    continue;
                }
                Some(_) => {}
            }
        }
        delete_json.push((ns.clone(), k.clone()));
    }

    let live_disclosure = live_pub_and_disclosure
        .map(|(_, disc)| disc)
        .unwrap_or_default();
    Ok((
        LiveTargetPlan {
            preserve_live_keys,
            delete_json,
            live_disclosure,
        },
        skip_incoming_keys,
    ))
}

/// Row-level live target preservation check for `IncludePrivate` streaming imports
/// (zero in-RAM `live_docs` map). Returns `Ok(Some(true))` to preserve, `Ok(Some(false))`
/// to delete/replace, and `Ok(None)` to ignore non-schema namespaces.
#[cfg(feature = "sqlite-store")]
pub(crate) fn classify_live_row_for_private_import(
    ns: &str,
    live_val: &Value,
    incoming_has_namespace: impl Fn(&str) -> Result<bool>,
) -> Result<Option<bool>> {
    let Some(spec) = lookup_json_namespace(ns) else {
        return Ok(None);
    };
    if !spec.archive_policy.is_archive_eligible()
        || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
        || (spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted
            && !incoming_has_namespace(ns)?)
    {
        return Ok(Some(true));
    }
    if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
        && !mutation_receipt_included_in_archive(live_val, true)?
    {
        return Ok(Some(true));
    }
    Ok(Some(false))
}

/// Paged taint conflict check, settled transcript non-regression reconciliation, and
/// visual live-authority fence for streaming mounted imports.
#[cfg(feature = "sqlite-store")]
pub(crate) fn reconcile_stream_taints_turns_and_visual(
    stage: &'static str,
    scope: &MemoryArchiveScope,
    include_private: bool,
    staged_snap: &dyn StorageSnapshot,
    live_work_snap: &dyn StorageSnapshot,
    live_snap: &dyn StorageSnapshot,
    staged_rewrite_mutations: &mut Vec<Mutation>,
) -> Result<()> {
    use super::paged_staging::visit_json_namespace_paged;
    use super::projection::{
        reconcile_transcript_non_regression, validate_visual_archive_import_against_live,
    };

    visit_json_namespace_paged(staged_snap, PERCEPTION_TURN_TAINT_NAMESPACE, |k, v| {
        if let Some(live_val) = live_work_snap.get_json(PERCEPTION_TURN_TAINT_NAMESPACE, k)? {
            if &live_val != v {
                return Err(Error::conflict(
                    stage,
                    format!("incoming perception taint conflicts with local taint {k}"),
                ));
            }
            staged_rewrite_mutations.push(Mutation::DeleteJsonIfPresent {
                namespace: PERCEPTION_TURN_TAINT_NAMESPACE.to_string(),
                key: k.to_string(),
            });
        }
        Ok(())
    })?;

    if include_private && scope.mounted_subject_id().is_some() {
        let mut live_turns = BTreeMap::new();
        visit_json_namespace_paged(
            live_work_snap,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            |k, v| {
                live_turns.insert(k.to_string(), v.clone());
                Ok(())
            },
        )?;
        let mut live_jobs = Vec::new();
        visit_json_namespace_paged(live_snap, PROCEDURAL_FEEDBACK_JOB_NAMESPACE, |_, v| {
            let job: ProceduralFeedbackJobV2 = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            job.validate()?;
            live_jobs.push(job);
            Ok(())
        })?;
        let mut inc_turns = BTreeMap::new();
        visit_json_namespace_paged(
            staged_snap,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            |k, v| {
                inc_turns.insert(k.to_string(), v.clone());
                Ok(())
            },
        )?;
        let rebound =
            reconcile_transcript_non_regression(scope, &live_turns, &live_jobs, &mut inc_turns)?;
        if rebound {
            let mut rebound_turns = BTreeMap::new();
            for (k, v) in &inc_turns {
                if staged_snap
                    .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, k)?
                    .as_ref()
                    != Some(v)
                {
                    staged_rewrite_mutations.push(Mutation::PutJson {
                        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        key: k.clone(),
                        value: v.clone(),
                    });
                    rebound_turns.insert(k.clone(), v.clone());
                }
            }
            refresh_rebound_turn_recall_refs(
                stage,
                staged_snap,
                &rebound_turns,
                staged_rewrite_mutations,
            )?;
        }
    }

    if scope.mounted_subject_id().is_some() {
        let mut episodes = BTreeMap::new();
        visit_json_namespace_paged(staged_snap, PERCEPTION_EPISODE_NAMESPACE, |k, v| {
            episodes.insert(k.to_string(), v.clone());
            Ok(())
        })?;
        let mut hist_auths = BTreeMap::new();
        visit_json_namespace_paged(
            staged_snap,
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
            |k, v| {
                hist_auths.insert(k.to_string(), v.clone());
                Ok(())
            },
        )?;
        validate_visual_archive_import_against_live(scope, &episodes, &hist_auths, |ns, k| {
            live_snap.get_json(ns, k)
        })?;
    }
    Ok(())
}

/// Checks incoming public event addresses against the live target's current disclosure.
pub(crate) fn check_incoming_event_disclosure(
    stage: &'static str,
    event: &crate::storage::types::MemoryStoreEvent,
    policy: MemorySpacePrivateMaterialPolicy,
    live_disclosure: &ArchiveEventDisclosure,
) -> Result<()> {
    if !live_disclosure.permits(event, policy) {
        return Err(Error::config_code(
            stage,
            "event_outside_current_disclosure",
        ));
    }
    if !policy.includes_private()
        && !live_disclosure.public_event_address_is_disclosed(&event.plane, &event.record_key)
    {
        return Err(Error::config_code(
            stage,
            "event_outside_current_disclosure",
        ));
    }
    Ok(())
}

/// Builds fresh `procedural_source_dependents` roots for an unpublished new SQLite restore.
/// Uses `private_restore_root_in_snapshot` so both `Present` and `Terminated` heads succeed.
pub(crate) fn plan_restore_source_dependents_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    tx_id: &str,
) -> Result<Vec<(String, String, Value)>> {
    let mut out = Vec::new();
    for ns in [
        LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    ] {
        super::paged_staging::visit_json_namespace_paged(snap, ns, |_, val| {
            let root: ProceduralSourceDependentsRootV1 =
                private_restore_root_in_snapshot(snap, ns, val, scope.memory_space_id(), tx_id)?;
            let key = root.physical_key.clone();
            let encoded = bm_core::compact_runtime::json::to_value(root)
                .map_err(|e| Error::config("memory_space_archive_stream", e.to_string()))?;
            out.push((
                PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.to_string(),
                key,
                encoded,
            ));
            Ok(())
        })?;
    }
    Ok(out)
}

/// Computes `procedural_source_dependents` preconditions and mutations for mounted imports.
///
/// Brand-new source owners (absent in `live_snap`) are initialized via
/// `private_restore_root_in_snapshot` (handling `Image::Terminated` cleanly), while
/// existing or deleted source owners flow through `append_source_dependents_in_snapshot`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_archive_source_dependents_in_snapshot(
    live_snap: &dyn StorageSnapshot,
    incoming_snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    delete_json: &[(String, String)],
    incoming_puts: &[(String, String, Value)],
    now_secs: u64,
    capacity: StoreCapacityBudget,
) -> Result<(Vec<Precondition>, Vec<Mutation>)> {
    let mut dep_scope = StoreEventScope::system("post_turn.procedural.source_archive_replace")
        .with_memory_space(scope.memory_space_id());
    if let Some(subject) = scope.mounted_subject_id() {
        dep_scope = dep_scope.with_subject(subject);
    } else {
        dep_scope = dep_scope.with_shared_program();
    }

    let mut existing_batch = WriteBatch::new("archive_source_deps_existing");
    let mut brand_new = Vec::new();
    for (ns, k) in delete_json {
        existing_batch
            .mutations
            .push(Mutation::DeleteJsonIfPresent {
                namespace: ns.clone(),
                key: k.clone(),
            });
    }
    for (ns, k, v) in incoming_puts {
        let is_source_ns = matches!(
            ns.as_str(),
            LONG_TERM_HEAD_MANIFEST_NAMESPACE | GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
        );
        if is_source_ns && live_snap.get_json(ns, k)?.is_none() {
            brand_new.push((ns.as_str(), v));
        } else {
            existing_batch.mutations.push(Mutation::PutJson {
                namespace: ns.clone(),
                key: k.clone(),
                value: v.clone(),
            });
        }
    }

    let orig_len = existing_batch.mutations.len();
    append_source_dependents_in_snapshot(
        live_snap,
        &dep_scope,
        &mut existing_batch,
        None,
        now_secs,
        capacity,
    )?;
    let mut preconditions = existing_batch.preconditions;
    let mut mutations: Vec<Mutation> = existing_batch
        .mutations
        .into_iter()
        .skip(orig_len)
        .collect();

    for (ns, val) in brand_new {
        let root: ProceduralSourceDependentsRootV1 = private_restore_root_in_snapshot(
            incoming_snap,
            ns,
            val,
            scope.memory_space_id(),
            "archive_import_source_deps",
        )?;
        let key = root.physical_key.clone();
        let encoded = bm_core::compact_runtime::json::to_value(root)
            .map_err(|e| Error::config("memory_space_import", e.to_string()))?;
        preconditions.push(Precondition::JsonAbsent {
            namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.to_string(),
            key: key.clone(),
        });
        mutations.push(Mutation::PutJson {
            namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.to_string(),
            key,
            value: encoded,
        });
    }

    let mut dep_events = Vec::new();
    for m in &mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = m
        else {
            continue;
        };
        if namespace != PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE {
            continue;
        }
        if live_snap.get_json(namespace, key)?.as_ref() == Some(value) {
            continue;
        }
        let bytes = bm_core::compact_runtime::json::to_vec(value)
            .map_err(|e| Error::config("memory_space_import", e.to_string()))?;
        let content_hash = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(&bytes)
        );
        let tx_id = value
            .get("last_change")
            .and_then(|c| c.get("transaction_id"))
            .and_then(Value::as_str)
            .unwrap_or("archive_import_source_deps");
        let ev = MemoryStoreEvent::new(
            crate::runtime::scoped_adapters::next_event_id("archive-src-dep"),
            MemoryStoreEventKind::MemoryWrite,
            dep_scope.clone(),
            now_secs,
        )
        .with_plane(PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE)
        .with_record_key(key.clone())
        .with_content_hash(content_hash)
        .with_payload("operation", "post_turn.procedural.source_archive_replace")
        .with_payload("transaction_id", tx_id);
        dep_events.push(Mutation::AppendEvent(ev));
    }
    mutations.extend(dep_events);

    Ok((preconditions, mutations))
}

/// Refreshes ONLY recall-index entries and owner-scope bindings referencing rebound settled turns,
/// leaving unrelated aux manifests (e.g., attr/derived_ref) and non-turn bindings untouched.
pub(super) fn refresh_rebound_turn_recall_refs(
    stage: &'static str,
    staged_snap: &dyn StorageSnapshot,
    rebound_turns: &BTreeMap<String, Value>,
    out: &mut Vec<Mutation>,
) -> Result<()> {
    use crate::runtime::recall_store::index::{
        decode_typed_recall_index, ArchiveRecallAddress, ConversationTranscriptAuxManifest,
        ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind,
        ARCHIVE_RECALL_ADDRESS_NAMESPACE, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    };
    use crate::runtime::recall_store::manifests::{
        RecallOwnerScopeBinding, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
    };
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
    use sha2::{Digest, Sha256};

    if rebound_turns.is_empty() {
        return Ok(());
    }
    let enc = |v: &Value| {
        bm_core::compact_runtime::json::to_vec(v).map_err(|e| Error::config(stage, e.to_string()))
    };
    super::paged_staging::visit_json_namespace_paged(
        staged_snap,
        RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
        |k, v| {
            let b: RecallOwnerScopeBinding = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(stage, e.to_string()))?;
            b.validate()?;
            if b.owner_kind == "json" && b.owner_namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            {
                if let Some(turn_val) = rebound_turns.get(&b.owner_key) {
                    let rebuilt = RecallOwnerScopeBinding::build(
                        &b.memory_space_id,
                        &b.mounted_subject_id,
                        &b.owner_kind,
                        &b.owner_namespace,
                        &b.owner_key,
                        &format!("sha256:{:x}", Sha256::digest(enc(turn_val)?)),
                    )?;
                    out.push(Mutation::PutJson {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        key: k.to_string(),
                        value: bm_core::compact_runtime::json::to_value(rebuilt)
                            .map_err(|e| Error::config(stage, e.to_string()))?,
                    });
                }
            }
            Ok(())
        },
    )?;
    let refresh_entries =
        |entries: &[RecallIndexAddress]| -> Result<(bool, Vec<RecallIndexAddress>)> {
            let mut changed = false;
            let mut next = Vec::with_capacity(entries.len());
            for entry in entries {
                if entry.kind == RecallIndexAddressKind::Json
                    && entry.namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                {
                    if let Some(turn_val) = rebound_turns.get(&entry.key) {
                        next.push(RecallIndexAddress::json(
                            &entry.namespace,
                            &entry.key,
                            entry.revision,
                            entry.updated_at,
                            turn_val,
                        )?);
                        changed = true;
                        continue;
                    }
                }
                next.push(entry.clone());
            }
            Ok((changed, next))
        };
    for ns in [
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    ] {
        super::paged_staging::visit_json_namespace_paged(staged_snap, ns, |k, v| {
            let updated: Option<Value> = match ns {
                CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
                    let m =
                        decode_typed_recall_index::<ConversationTranscriptPageIndex>(k, v.clone())?;
                    let (changed, next) = refresh_entries(&m.entries)?;
                    if changed {
                        Some(
                            bm_core::compact_runtime::json::to_value(
                                ConversationTranscriptPageIndex::build(
                                    m.revision,
                                    &m.memory_space_id,
                                    &m.mounted_subject_id,
                                    &m.channel_id,
                                    &m.conversation_id,
                                    &m.page_id,
                                    next,
                                )?,
                            )
                            .map_err(|e| Error::config(stage, e.to_string()))?,
                        )
                    } else {
                        None
                    }
                }
                CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
                    let m = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                        k,
                        v.clone(),
                    )?;
                    let (changed, next) = refresh_entries(&m.entries)?;
                    if changed {
                        Some(
                            bm_core::compact_runtime::json::to_value(
                                ConversationTranscriptAuxManifest::build(
                                    m.revision,
                                    &m.memory_space_id,
                                    &m.mounted_subject_id,
                                    &m.channel_id,
                                    &m.conversation_id,
                                    &m.turn_id,
                                    next,
                                )?,
                            )
                            .map_err(|e| Error::config(stage, e.to_string()))?,
                        )
                    } else {
                        None
                    }
                }
                ARCHIVE_RECALL_ADDRESS_NAMESPACE => {
                    let m = decode_typed_recall_index::<ArchiveRecallAddress>(k, v.clone())?;
                    let (changed, next) = refresh_entries(&m.entries)?;
                    if changed {
                        Some(
                            bm_core::compact_runtime::json::to_value(
                                m.with_entries(m.revision, next)?,
                            )
                            .map_err(|e| Error::config(stage, e.to_string()))?,
                        )
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(value) = updated {
                out.push(Mutation::PutJson {
                    namespace: ns.to_string(),
                    key: k.to_string(),
                    value,
                });
            }
            Ok(())
        })?;
    }
    Ok(())
}
