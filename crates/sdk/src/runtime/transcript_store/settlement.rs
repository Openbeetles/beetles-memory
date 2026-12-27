//! Store v33 single-source-of-truth turn settlement closure, supersession, and precondition merging.

use std::collections::BTreeMap;

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    long_term_version_scope_manifest_key, ConversationCatalogHead, ConversationKey,
    LongTermMemoryVersionScopeManifest, PreparedBlobWrite, TranscriptItemRecord,
    TranscriptLifecycleState, TranscriptTurnHeader,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    next_entry_revision, replace_recall_index_address, ConversationRecallManifest,
    ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition};

use super::keyring_and_pages::{
    conversation_page_for_sequence, load_catalog_head_exact_in_snapshot,
    load_conversation_page_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_turn_items_in_snapshot, load_validated_page_headers_in_snapshot,
    plan_catalog_updates_in_snapshot, plan_conversation_head, plan_conversation_page,
    plan_query_keyring_in_snapshot, CATALOG_STAGE,
};
use super::keys::CatalogAccumulator;
use super::message_index::{portable_message_index_budget, MessageIndexRow, PlannedIndexUpdate};
use super::{current_unix_secs, decode_json_value, to_json_value, OPS_STAGE};

pub(crate) const LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE: &str =
    "long_term_version_scope_manifests";

pub(crate) struct SettledTurnClosureInput<'a> {
    pub header: &'a mut TranscriptTurnHeader,
    pub items: &'a [TranscriptItemRecord],
    pub staged_blobs: &'a [PreparedBlobWrite],
}

pub(crate) struct SettlementClosurePlan {
    pub owner_mutations: Vec<Mutation>,
    pub index_plans: Vec<PlannedIndexUpdate>,
    pub extra_preconditions: Vec<Precondition>,
}

/// Merges preconditions while rejecting incompatible expectations for the same `(ns, key)`.
pub(crate) fn merge_preconditions(
    target: &mut Vec<Precondition>,
    incoming: impl IntoIterator<Item = Precondition>,
) -> Result<()> {
    for pre in incoming {
        match &pre {
            Precondition::JsonAbsent { namespace, key } => {
                if let Some(existing) = target.iter().find(|p| match p {
                    Precondition::JsonAbsent {
                        namespace: n,
                        key: k,
                    }
                    | Precondition::JsonExact {
                        namespace: n,
                        key: k,
                        ..
                    } => n == namespace && k == key,
                    _ => false,
                }) {
                    if existing != &pre {
                        return Err(Error::conflict(
                            OPS_STAGE,
                            format!("conflicting json precondition for {namespace}/{key}"),
                        ));
                    }
                    continue;
                }
                target.push(pre);
            }
            Precondition::JsonExact { namespace, key, .. } => {
                if let Some(existing) = target.iter().find(|p| match p {
                    Precondition::JsonAbsent {
                        namespace: n,
                        key: k,
                    }
                    | Precondition::JsonExact {
                        namespace: n,
                        key: k,
                        ..
                    } => n == namespace && k == key,
                    _ => false,
                }) {
                    if existing != &pre {
                        return Err(Error::conflict(
                            OPS_STAGE,
                            format!("conflicting json precondition for {namespace}/{key}"),
                        ));
                    }
                    continue;
                }
                target.push(pre);
            }
            _ => {
                if !target.contains(&pre) {
                    target.push(pre);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn transcript_factual_guard_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
) -> Result<(u64, Precondition)> {
    let factual_root_key =
        long_term_version_scope_manifest_key(&key.memory_space_id, &key.memory_space_id)?;
    let factual_root_before = snap.get_json(
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        &factual_root_key,
    )?;
    let factual_revision = factual_root_before
        .as_ref()
        .map(|value| {
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionScopeManifest>(
                value,
            )
        })
        .transpose()
        .map_err(|error| Error::config("transcript_factual_admission", error.to_string()))?
        .map(|root| root.manifest_revision)
        .unwrap_or(0);
    let precondition = match factual_root_before {
        Some(expected) => Precondition::JsonExact {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: factual_root_key,
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: factual_root_key,
        },
    };
    Ok((factual_revision, precondition))
}

pub(crate) fn transcript_catalog_head_after_append_headers(
    previous: Option<&ConversationCatalogHead>,
    manifest: &ConversationRecallManifest,
    appended: &[&TranscriptTurnHeader],
) -> Result<ConversationCatalogHead> {
    let first = appended
        .first()
        .ok_or_else(|| Error::config(CATALOG_STAGE, "appended header batch cannot be empty"))?;
    if let Some(previous) = previous {
        if previous.revision.saturating_add(1) != manifest.revision
            || previous.head_digest == manifest.head_digest
            || previous.key != first.key
            || previous.mounted_subject_id != first.mounted_subject_id
        {
            return Err(Error::config(
                CATALOG_STAGE,
                "catalog head is not the exact predecessor of the transcript head",
            ));
        }
    }
    let mut catalog = previous
        .map(CatalogAccumulator::from_head)
        .unwrap_or_default();
    for header in appended {
        header.validate_header()?;
        catalog.observe_header(header);
    }
    catalog.finish(manifest, previous.map_or(1, |head| head.content_generation))
}

pub(crate) fn transcript_catalog_head_from_headers(
    manifest: &ConversationRecallManifest,
    headers: &[TranscriptTurnHeader],
) -> Result<ConversationCatalogHead> {
    let mut catalog = CatalogAccumulator::default();
    for header in headers {
        header.validate_header()?;
        catalog.observe_header(header);
    }
    catalog.finish(manifest, manifest.revision)
}

/// Validates and stages `supersedes_turn_id` on settled v33 turn/item rows.
/// Forbids self-supersession, rejects open turns, and NEVER resurrects `RawDeleted`.
pub(crate) fn stage_superseded_v32_turn_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject_id: &str,
    header: &TranscriptTurnHeader,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<Option<(TranscriptTurnHeader, Vec<TranscriptItemRecord>)>> {
    let Some(old_turn_id) = header.supersedes_turn_id.as_deref() else {
        return Ok(None);
    };
    if old_turn_id == header.turn_id {
        return Err(Error::config_code(
            OPS_STAGE,
            "supersedes_turn_cannot_reference_self",
        ));
    }
    let old_turn_key = TranscriptTurnHeader::storage_key_for(&header.key, subject_id, old_turn_id);
    let raw_old = snap
        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &old_turn_key)?
        .ok_or_else(|| Error::config_code(OPS_STAGE, "superseded_turn_not_found"))?;
    let mut old_header: TranscriptTurnHeader = decode_json_value(raw_old.clone())?;
    if old_header.source_scope != header.source_scope {
        return Err(Error::not_found(OPS_STAGE, "turn not found"));
    }
    if old_header.turn_phase.is_open() {
        return Err(Error::conflict(
            OPS_STAGE,
            "cannot_supersede_unsettled_open_turn",
        ));
    }
    merge_preconditions(
        preconditions,
        [Precondition::JsonExact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: old_turn_key.clone(),
            expected: raw_old,
        }],
    )?;
    if old_header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
        return Ok(None);
    }
    old_header.lifecycle_state = TranscriptLifecycleState::Superseded;
    old_header.updated_at = old_header.updated_at.max(now_secs);
    if let Some(summary) = old_header.settled_summary.as_mut() {
        summary.refresh_host_ui_stats(old_header.lifecycle_state, old_header.redaction_state);
    }
    old_header.validate_header()?;

    let mut old_items = load_turn_items_in_snapshot(snap, subject_id, &old_header)?;
    for old_item in &mut old_items {
        if old_item.lifecycle_state != TranscriptLifecycleState::RawDeleted {
            let item_key = old_item.storage_key();
            if let Some(raw_item) =
                snap.get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
            {
                merge_preconditions(
                    preconditions,
                    [Precondition::JsonExact {
                        namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        key: item_key.clone(),
                        expected: raw_item,
                    }],
                )?;
            }
            old_item.lifecycle_state = TranscriptLifecycleState::Superseded;
            old_item.validate_item()?;
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item_key,
                value: to_json_value(old_item)?,
            });
        }
    }
    mutations.push(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: old_turn_key,
        value: to_json_value(&old_header)?,
    });
    Ok(Some((old_header, old_items)))
}

/// Plans Store v33 single-source-of-truth settlement closure for 1+ contiguous turns
/// plus an optional `superseded_old` turn. Coalesces shared page_ids to guarantee zero
/// duplicate `(namespace, key)` entries in `WriteBatch`.
pub(crate) fn plan_v33_settled_closure_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject_id: &str,
    key: &ConversationKey,
    turns: &mut [SettledTurnClosureInput<'_>],
    budget: &TranscriptGovernanceBudget,
    superseded_old: Option<(&TranscriptTurnHeader, &[TranscriptItemRecord])>,
) -> Result<SettlementClosurePlan> {
    if turns.is_empty() {
        return Err(Error::config_code(OPS_STAGE, "empty_settlement_closure"));
    }
    let (_, head, head_before) =
        load_conversation_recall_manifest_in_snapshot(snap, key, subject_id)?;
    if let Some(head) = head.as_ref() {
        if head.mounted_subject_id != subject_id {
            return Err(Error::config(
                "conversation_transcript_head",
                "conversation head subject mismatch",
            ));
        }
    }

    let (factual_revision, factual_guard) = transcript_factual_guard_in_snapshot(snap, key)?;
    let mut owner_mutations = Vec::new();
    let mut extra_preconditions = vec![factual_guard];
    let mut pages = BTreeMap::<
        u64,
        (
            Option<ConversationTranscriptPageIndex>,
            Option<Value>,
            Vec<RecallIndexAddress>,
        ),
    >::new();

    let ensure_page = |pages: &mut BTreeMap<
        u64,
        (
            Option<ConversationTranscriptPageIndex>,
            Option<Value>,
            Vec<RecallIndexAddress>,
        ),
    >,
                       page_id: u64|
     -> Result<()> {
        if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page_id) {
            let (_, page, before) =
                load_conversation_page_in_snapshot(snap, key, subject_id, page_id)?;
            let entries = page.as_ref().map(|p| p.entries.clone()).unwrap_or_default();
            entry.insert((page, before, entries));
        }
        Ok(())
    };

    let index_budget = portable_message_index_budget(budget);

    if let Some((old_header, old_items)) = superseded_old {
        let old_page_id = conversation_page_for_sequence(old_header.turn_seq)?;
        ensure_page(&mut pages, old_page_id)?;
        let old_key = old_header.storage_key();
        let old_val = to_json_value(old_header)?;
        let page_state = pages.get_mut(&old_page_id).expect("page loaded");
        let old_addr = RecallIndexAddress::json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &old_key,
            next_entry_revision(
                &page_state.2,
                RecallIndexAddressKind::Json,
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &old_key,
            ),
            old_header.updated_at,
            &old_val,
        )?;
        page_state.2 = replace_recall_index_address(&page_state.2, old_addr);

        for row in MessageIndexRow::for_turn_header_and_items(old_header, old_items, &index_budget)?
        {
            let row_key = row.key();
            let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &row_key)?;
            merge_preconditions(
                &mut extra_preconditions,
                [match before_row {
                    Some(expected) => Precondition::JsonExact {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                    },
                }],
            )?;
            owner_mutations.push(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: row_key,
                value: to_json_value(&row)?,
            });
        }
    }

    let mut next_sequence = head
        .as_ref()
        .map(|h| h.last_sequence.saturating_add(1))
        .unwrap_or(1);

    for turn in turns.iter_mut() {
        turn.header.factual_admission_revision = factual_revision;
        if turn.header.turn_seq != next_sequence {
            return Err(Error::config_code(
                OPS_STAGE,
                "settled_turn_sequence_must_match_manifest_next",
            ));
        }
        turn.header.validate_header()?;
        let turn_key = turn.header.storage_key();
        let header_value = to_json_value(&*turn.header)?;
        let page_id = conversation_page_for_sequence(next_sequence)?;
        ensure_page(&mut pages, page_id)?;
        let page_state = pages.get_mut(&page_id).expect("page loaded");
        let address = RecallIndexAddress::json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key,
            next_entry_revision(
                &page_state.2,
                RecallIndexAddressKind::Json,
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &turn_key,
            ),
            turn.header.updated_at,
            &header_value,
        )?;
        page_state.2 = replace_recall_index_address(&page_state.2, address);

        let staged_blobs = turn.staged_blobs;
        let msg_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
            turn.header,
            turn.items,
            &index_budget,
            |blob_key| {
                if let Some(staged) = staged_blobs.iter().find(|b| b.blob_key == blob_key) {
                    return Ok(Some(staged.bytes.clone()));
                }
                snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
            },
        )?;
        for row in msg_rows {
            let row_key = row.key();
            let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &row_key)?;
            merge_preconditions(
                &mut extra_preconditions,
                [match before_row {
                    Some(expected) => Precondition::JsonExact {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                    },
                }],
            )?;
            owner_mutations.push(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: row_key,
                value: to_json_value(&row)?,
            });
        }
        next_sequence = next_sequence.saturating_add(1);
    }

    let final_sequence = next_sequence.saturating_sub(1);
    let head_plan = plan_conversation_head(
        key,
        subject_id,
        head.as_ref(),
        head_before,
        final_sequence,
        final_sequence,
    )?;
    let next_manifest: ConversationRecallManifest = decode_json_value(head_plan.2.clone())?;
    let previous_catalog_head = load_catalog_head_exact_in_snapshot(snap, key, subject_id)?;
    let catalog_head = if let Some((old_header, _)) = superseded_old {
        let mut all_headers = Vec::new();
        if let Some(prev_head) = head.as_ref() {
            for pid in 0..prev_head.page_count {
                let page_headers =
                    load_validated_page_headers_in_snapshot(snap, key, subject_id, prev_head, pid)?;
                for mut h in page_headers {
                    if h.turn_id == old_header.turn_id {
                        h = old_header.clone();
                    }
                    all_headers.push(h);
                }
            }
        }
        for turn in turns.iter() {
            all_headers.push(turn.header.clone());
        }
        transcript_catalog_head_from_headers(&next_manifest, &all_headers)?
    } else {
        let appended_refs: Vec<&TranscriptTurnHeader> = turns.iter().map(|t| &*t.header).collect();
        transcript_catalog_head_after_append_headers(
            previous_catalog_head.as_ref(),
            &next_manifest,
            &appended_refs,
        )?
    };

    let mut index_plans = Vec::with_capacity(pages.len() + 4);
    index_plans.push(head_plan);
    for (page_id, (page, page_before, entries)) in pages {
        index_plans.push(plan_conversation_page(
            key,
            subject_id,
            page_id,
            page.as_ref(),
            page_before,
            entries,
        )?);
    }
    index_plans.extend(plan_catalog_updates_in_snapshot(
        snap,
        std::slice::from_ref(&catalog_head),
    )?);
    if let Some(keyring) =
        plan_query_keyring_in_snapshot(snap, &key.memory_space_id, current_unix_secs().max(1))?
    {
        index_plans.push(keyring);
    }

    Ok(SettlementClosurePlan {
        owner_mutations,
        index_plans,
        extra_preconditions,
    })
}

pub(crate) fn append_planned_index_updates(
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
    index_plans: Vec<PlannedIndexUpdate>,
) -> Result<()> {
    for (ns, k, v, before) in index_plans {
        merge_preconditions(
            preconditions,
            [match before {
                Some(expected) => Precondition::JsonExact {
                    namespace: ns.to_string(),
                    key: k.clone(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: ns.to_string(),
                    key: k.clone(),
                },
            }],
        )?;
        mutations.push(Mutation::PutJson {
            namespace: ns.to_string(),
            key: k,
            value: v,
        });
    }
    Ok(())
}
