//! Archive projection & shared live-target reconciliation guards used by both portable
//! and streaming archive import/export.

use std::collections::BTreeMap;

use bm_core::memory::{ProceduralFeedbackJobV2, TranscriptLifecycleState, TranscriptTurnHeader};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpaceImportConflict, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::{
    perception_source_fence_key, project_perception_semantic_archive_doc,
    rebuild_perception_archive_roots, PerceptionEpisodeEvidenceV1,
    PerceptionHistoricalAuthorizationV1, PerceptionSourceAuthorizationV1, PerceptionSourceFenceV1,
    PerceptionSourceRetentionBanV1, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_MEDIA_NAMESPACE, PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};
use crate::runtime::transcript_store::catalog_state::scrub_open_v32_turns_from_snapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::StoreSnapshot;

use super::closure_rebuild::{
    governed_snapshot_owner_refs, rebuild_projected_evidence_source_claim_closure,
    rebuild_projected_facet_closure, rebuild_projected_long_term_private_closure,
    validate_scoped_governed_closure,
};
use super::disclosure::{
    event_matches_archive_scope, json_document_is_protected_owner,
    public_procedural_turn_header_projection, snapshot_doc_requires_private_export,
    snapshot_namespace_requires_private_export, ArchiveEventDisclosure,
};
use super::graph_and_manifest_rebuild::{
    rebuild_disclosed_recall_manifest_closure,
    rebuild_disclosed_recall_manifest_closure_with_blob_fallback, rebuild_projected_graph_closure,
};
use super::scope_ownership::validate_scoped_snapshot_ownership;

const EXPORT_STAGE: &str = "memory_space_export";
const IMPORT_STAGE: &str = "memory_space_import";

pub(crate) fn typed_import_conflict(conflict: MemorySpaceImportConflict) -> Error {
    Error::Other {
        stage: IMPORT_STAGE,
        source: Box::new(conflict),
    }
}

pub(crate) fn project_shared_program_archive(
    snapshot: &mut StoreSnapshot,
    scope: &MemoryArchiveScope,
    policy: MemorySpacePrivateMaterialPolicy,
) -> Result<usize> {
    let before = snapshot.json.values().map(BTreeMap::len).sum::<usize>() + snapshot.events.len();
    snapshot.json.clear();
    snapshot.blobs.clear();
    let disclosure = ArchiveEventDisclosure::default();
    snapshot
        .events
        .retain(|ev| event_matches_archive_scope(ev, scope) && disclosure.permits(ev, policy));
    let after = snapshot.events.len();
    Ok(before.saturating_sub(after))
}

pub(crate) fn project_subject_archive(
    snapshot: &mut StoreSnapshot,
    scope: &MemoryArchiveScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_ltm_revisions: usize,
) -> Result<(usize, ArchiveEventDisclosure)> {
    project_subject_archive_with_blob_fallback(
        snapshot,
        None,
        scope,
        include_private,
        include_visual_media,
        capacity,
        max_retained_ltm_revisions,
    )
}

fn retain_owned_transcript_blobs(snapshot: &mut StoreSnapshot) -> Result<()> {
    if let Some(blobs) = snapshot
        .blobs
        .get_mut(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE)
    {
        let kept_keys: std::collections::BTreeSet<String> = match snapshot
            .json
            .get(crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
        {
            Some(items) => {
                crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners(
                    items,
                )?
                .into_keys()
                .collect()
            }
            None => std::collections::BTreeSet::new(),
        };
        blobs.retain(|k, _| kept_keys.contains(k));
        if blobs.is_empty() {
            snapshot
                .blobs
                .remove(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE);
        }
    }
    Ok(())
}

fn allowed_blob_keys_for_snapshot(
    snapshot: &StoreSnapshot,
    scope: &MemoryArchiveScope,
    include_visual_media: bool,
) -> Result<std::collections::BTreeSet<(String, String)>> {
    let mut allowed = std::collections::BTreeSet::new();
    if include_visual_media {
        let flat: Vec<(&str, &str, &Value)> = snapshot
            .json
            .iter()
            .flat_map(|(ns, m)| m.iter().map(move |(k, v)| (ns.as_str(), k.as_str(), v)))
            .collect();
        let media_owners = crate::runtime::perception_store::scoped_visual_media_owners(
            scope.memory_space_id(),
            scope.mounted_subject_id(),
            &flat,
        )?;
        for key in media_owners.into_keys() {
            allowed.insert((PERCEPTION_MEDIA_NAMESPACE.to_string(), key));
        }
    }
    if let Some(items) = snapshot
        .json
        .get(crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
    {
        let transcript_owners =
            crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners(items)?;
        for key in transcript_owners.into_keys() {
            allowed.insert((CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(), key));
        }
    }
    Ok(allowed)
}

fn strip_protected_and_local_subject_docs(
    snapshot: &mut StoreSnapshot,
    include_visual_media: bool,
) -> Result<()> {
    // Drop protected local owners, live visual auth, and query keyring.
    // Structural local-only drops are NOT privacy redactions (matches legacy projection).
    let mut kept_json = BTreeMap::new();
    for (ns, map) in std::mem::take(&mut snapshot.json) {
        if ns == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
            || ns == TRANSCRIPT_QUERY_KEYRING_NAMESPACE
        {
            continue;
        }
        let mut kept_ns = BTreeMap::new();
        for (k, mut v) in map {
            if json_document_is_protected_owner(&ns, &v)? {
                continue;
            }
            if !include_visual_media {
                if let Some(semantic) = project_perception_semantic_archive_doc(&ns, &k, &v)? {
                    v = semantic;
                }
            }
            kept_ns.insert(k, v);
        }
        if !kept_ns.is_empty() {
            kept_json.insert(ns, kept_ns);
        }
    }
    snapshot.json = kept_json;
    Ok(())
}

fn prune_private_subject_archive(
    snapshot: &mut StoreSnapshot,
    space: &str,
    subject: &str,
    capacity: StoreCapacityBudget,
    max_retained_ltm_revisions: usize,
) -> Result<(usize, ArchiveEventDisclosure)> {
    let mut redactions = 0usize;
    let before_owners = governed_snapshot_owner_refs(snapshot)?;
    let removed_addresses = rebuild_projected_long_term_private_closure(
        snapshot,
        space,
        capacity.kv_max_entries,
        max_retained_ltm_revisions,
    )?;
    redactions += removed_addresses
        .values()
        .map(std::collections::BTreeSet::len)
        .sum::<usize>();
    let mut pub_json = BTreeMap::new();
    for (ns, map) in std::mem::take(&mut snapshot.json) {
        let kept: BTreeMap<String, Value> = map
            .into_iter()
            .filter(|(_, v)| {
                if snapshot_doc_requires_private_export(&ns, v) {
                    redactions += 1;
                    false
                } else {
                    true
                }
            })
            .collect();
        if !kept.is_empty() {
            pub_json.insert(ns, kept);
        }
    }
    snapshot.json = pub_json;
    let before_blobs: usize = snapshot.blobs.values().map(BTreeMap::len).sum();
    snapshot
        .blobs
        .retain(|ns, _| !snapshot_namespace_requires_private_export(ns));
    redactions += before_blobs.saturating_sub(snapshot.blobs.values().map(BTreeMap::len).sum());
    let after_owners = governed_snapshot_owner_refs(snapshot)?;
    let owner_removed = before_owners != after_owners;
    rebuild_projected_evidence_source_claim_closure(
        snapshot,
        space,
        subject,
        capacity.kv_max_entries,
    )?;
    rebuild_projected_facet_closure(snapshot, space, subject, &after_owners)?;
    if owner_removed {
        rebuild_projected_graph_closure(snapshot, space, subject, &after_owners)?;
    }
    let disclosure = ArchiveEventDisclosure {
        removed_governed_owners: owner_removed,
        removed_addresses,
    };
    let ev_before = snapshot.events.len();
    snapshot
        .events
        .retain(|ev| disclosure.permits(ev, MemorySpacePrivateMaterialPolicy::ExcludePrivate));
    redactions += ev_before.saturating_sub(snapshot.events.len());
    rebuild_disclosed_recall_manifest_closure(snapshot)?;
    Ok((redactions, disclosure))
}

/// Projects a public (`ExcludePrivate`) subject snapshot for read-only archive root inspection.
///
/// Callers intentionally omit `PrivateArchiveOnly` tables (such as transcripts and visual
/// perception episodes) while retaining all `PublicClosure` and `PerDocumentPrivacyClass` tables
/// so private/visual-derived long-term memory and evidence pruning produces the exact same public
/// closure and `ArchiveEventDisclosure` as full `export_memory_space`. Corruption confined
/// strictly to `PrivateArchiveOnly` tables is detected by `IncludePrivate` or full export.
pub(crate) fn project_public_subject_archive_for_inspect(
    snapshot: &mut StoreSnapshot,
    scope: &MemoryArchiveScope,
    capacity: StoreCapacityBudget,
    max_retained_ltm_revisions: usize,
) -> Result<ArchiveEventDisclosure> {
    let (space, subject) = match scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => (memory_space_id.as_str(), mounted_subject_id.as_str()),
        MemoryArchiveScope::SharedProgram { .. } => {
            return Err(Error::config(EXPORT_STAGE, "subject scope required"));
        }
    };
    strip_protected_and_local_subject_docs(snapshot, false)?;
    validate_scoped_snapshot_ownership(snapshot, scope, capacity)?;
    snapshot.blobs.clear();
    let (_, disclosure) = prune_private_subject_archive(
        snapshot,
        space,
        subject,
        capacity,
        max_retained_ltm_revisions,
    )?;
    rebuild_perception_archive_roots(snapshot)?;
    validate_scoped_governed_closure(snapshot, scope, capacity)?;
    Ok(disclosure)
}

pub(crate) fn project_subject_archive_with_blob_fallback(
    snapshot: &mut StoreSnapshot,
    blob_fallback: Option<&dyn crate::storage::backend::StorageSnapshot>,
    scope: &MemoryArchiveScope,
    include_private: bool,
    include_visual_media: bool,
    capacity: StoreCapacityBudget,
    max_retained_ltm_revisions: usize,
) -> Result<(usize, ArchiveEventDisclosure)> {
    let (space, subject) = match scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => (memory_space_id.as_str(), mounted_subject_id.as_str()),
        MemoryArchiveScope::SharedProgram { .. } => {
            return Err(Error::config(EXPORT_STAGE, "subject scope required"));
        }
    };
    strip_protected_and_local_subject_docs(snapshot, include_visual_media)?;
    validate_scoped_snapshot_ownership(snapshot, scope, capacity)?;
    scrub_open_v32_turns_from_snapshot(snapshot)?;
    retain_owned_transcript_blobs(snapshot)?;
    if !include_visual_media {
        snapshot.blobs.remove(PERCEPTION_MEDIA_NAMESPACE);
    }
    rebuild_perception_archive_roots(snapshot)?;
    if let Some(fallback) = blob_fallback {
        let allowed = allowed_blob_keys_for_snapshot(snapshot, scope, include_visual_media)?;
        let view = super::snapshot_verify::SnapshotRefView::with_blob_fallback(
            snapshot, fallback, &allowed,
        );
        super::snapshot_verify::validate_scoped_governed_closure_in_snapshot(
            &view, scope, capacity,
        )?;
    } else {
        validate_scoped_governed_closure(snapshot, scope, capacity)?;
    }

    // Strip raw procedural evidence from turn headers.
    let mut procedural_redactions = 0usize;
    if let Some(turns) = snapshot
        .json
        .get_mut(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
    {
        for v in turns.values_mut() {
            let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|_| Error::config(EXPORT_STAGE, "invalid transcript archive record"))?;
            let projected = public_procedural_turn_header_projection(&header);
            if projected != header {
                *v = bm_core::compact_runtime::json::to_value(projected)
                    .map_err(|e| Error::config(EXPORT_STAGE, e.to_string()))?;
                procedural_redactions += 1;
            }
        }
    }
    if procedural_redactions > 0 {
        if let Some(fallback) = blob_fallback {
            let allowed = allowed_blob_keys_for_snapshot(snapshot, scope, include_visual_media)?;
            rebuild_disclosed_recall_manifest_closure_with_blob_fallback(
                snapshot,
                Some((fallback, &allowed)),
            )?;
        } else {
            rebuild_disclosed_recall_manifest_closure(snapshot)?;
        }
    }

    snapshot
        .events
        .retain(|ev| event_matches_archive_scope(ev, scope));
    retain_owned_transcript_blobs(snapshot)?;

    snapshot.blobs.retain(|ns, _| {
        (include_visual_media && ns == PERCEPTION_MEDIA_NAMESPACE)
            || (include_private && ns == CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE)
    });

    let (redactions, disclosure) = if !include_private {
        prune_private_subject_archive(
            snapshot,
            space,
            subject,
            capacity,
            max_retained_ltm_revisions,
        )?
    } else {
        (0usize, ArchiveEventDisclosure::default())
    };

    rebuild_perception_archive_roots(snapshot)?;
    if let Some(fallback) = blob_fallback {
        let allowed = allowed_blob_keys_for_snapshot(snapshot, scope, include_visual_media)?;
        let view = super::snapshot_verify::SnapshotRefView::with_blob_fallback(
            snapshot, fallback, &allowed,
        );
        super::snapshot_verify::validate_scoped_governed_closure_in_snapshot(
            &view, scope, capacity,
        )?;
    } else {
        validate_scoped_governed_closure(snapshot, scope, capacity)?;
    }
    Ok((redactions.saturating_add(procedural_redactions), disclosure))
}

/// Validates incoming visual episodes against live local tombstones, fences, bans,
/// and active source retention ceilings before committing any archive import.
pub(crate) fn validate_visual_archive_import_against_live(
    scope: &MemoryArchiveScope,
    episodes: &BTreeMap<String, Value>,
    historical_auths: &BTreeMap<String, Value>,
    mut read_live_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    for (key, value) in episodes {
        let ep: PerceptionEpisodeEvidenceV1 = bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|e| Error::config("visual_archive_import", e.to_string()))?;
        ep.validate_contract()?;
        if ep.key()? != *key
            || ep.memory_space_id != scope.memory_space_id()
            || scope.mounted_subject_id() != Some(ep.subject_id.as_str())
        {
            return Err(Error::config(
                "visual_archive_import",
                "episode differs from exact archive subject scope",
            ));
        }
        let hist_val = historical_auths.get(key).ok_or_else(|| {
            Error::config(
                "visual_archive_import",
                "episode lacks historical-only source authorization",
            )
        })?;
        let hist: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value_ref(hist_val)
                .map_err(|e| Error::config("visual_archive_import", e.to_string()))?;
        hist.validate_episode(&ep)?;
        if read_live_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, key)?.is_some() {
            return Err(Error::config(
                "visual_archive_import",
                "local deletion tombstone forbids restoring a visual episode",
            ));
        }
        let fence_key = perception_source_fence_key(
            &ep.memory_space_id,
            &ep.subject_id,
            ep.relationship_id.as_deref(),
            &ep.source,
        )?;
        if let Some(fv) = read_live_json(PERCEPTION_SOURCE_FENCE_NAMESPACE, &fence_key)? {
            let fence: PerceptionSourceFenceV1 = bm_core::compact_runtime::json::from_value(fv)
                .map_err(|e| Error::config("visual_archive_import", e.to_string()))?;
            fence.validate_contract()?;
            if fence.key()? != fence_key {
                return Err(Error::config(
                    "visual_archive_import",
                    "local source fence differs from archive identity",
                ));
            }
        }
        if read_live_json(PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &fence_key)?
            .map(|v| {
                let ban: PerceptionSourceRetentionBanV1 =
                    bm_core::compact_runtime::json::from_value(v)
                        .map_err(|e| Error::config("visual_archive_import", e.to_string()))?;
                ban.validate_contract()?;
                if ban.key()? != fence_key {
                    return Err(Error::config(
                        "visual_archive_import",
                        "local source ban differs from archive identity",
                    ));
                }
                Ok::<(), Error>(())
            })
            .transpose()?
            .is_some()
        {
            return Err(Error::config(
                "visual_archive_import",
                "local source ban forbids restoring a visual episode",
            ));
        }
        if let Some(av) = read_live_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &fence_key)? {
            let auth: PerceptionSourceAuthorizationV1 =
                bm_core::compact_runtime::json::from_value(av)
                    .map_err(|e| Error::config("visual_archive_import", e.to_string()))?;
            auth.validate_contract()?;
            if auth.key()? != fence_key || ep.retention_ceiling > auth.retention_ceiling {
                return Err(Error::config(
                    "visual_archive_import",
                    "current source authorization is stricter than archive episode",
                ));
            }
        }
    }
    Ok(())
}

/// Enforces non-regression of settled local transcript turns against incoming archive turns.
/// Returns `Ok(true)` if any incoming turn was upgraded with preserved local learning evidence
/// (so callers must rebuild disclosed recall manifests).
pub(crate) fn reconcile_transcript_non_regression(
    scope: &MemoryArchiveScope,
    live_turns: &BTreeMap<String, Value>,
    live_feedback_jobs: &[ProceduralFeedbackJobV2],
    incoming_turns: &mut BTreeMap<String, Value>,
) -> Result<bool> {
    let mut omitted = 0usize;
    let mut rebound = false;
    for (key, live_val) in live_turns {
        let actual: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(live_val)
            .map_err(|_| Error::config(IMPORT_STAGE, "invalid actual transcript source"))?;
        actual.validate_header()?;
        if actual.turn_phase.is_open() {
            continue;
        }
        if let Some(inc_val) = incoming_turns.get_mut(key) {
            let projected: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(inc_val).map_err(|_| {
                    Error::config(IMPORT_STAGE, "invalid incoming transcript projection")
                })?;
            if projected != public_procedural_turn_header_projection(&actual) {
                return Err(typed_import_conflict(
                    MemorySpaceImportConflict::ExistingTranscriptDiffers,
                ));
            }
            if inc_val != live_val {
                *inc_val = live_val.clone();
                rebound = true;
            }
        } else {
            let has_job = live_feedback_jobs.iter().any(|job| {
                let bm_core::memory::ProceduralLearningWorkV1::Feedback { source } = &job.work
                else {
                    return false;
                };
                source.identity.memory_space_id == actual.key.memory_space_id
                    && source.identity.mounted_subject_id == actual.mounted_subject_id
                    && source.identity.channel_id == actual.key.channel_id
                    && source.identity.conversation_id == actual.key.conversation_id
                    && source.identity.turn_id == actual.turn_id
            });
            if actual.learning_evidence.is_some()
                || actual.lifecycle_state == TranscriptLifecycleState::RawDeleted
                || has_job
            {
                return Err(typed_import_conflict(
                    MemorySpaceImportConflict::ProtectedTranscriptSourceMissing,
                ));
            }
            omitted += 1;
        }
    }
    if omitted > 0 {
        return Err(typed_import_conflict(
            MemorySpaceImportConflict::TranscriptTurnsOmitted {
                scope: scope.clone(),
                turn_count: omitted,
            },
        ));
    }
    Ok(rebound)
}
