//! `DomainMaintenanceHook` for transcript authoritative closure verification and derived-index repair.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    ConversationCatalogHead, ConversationKey, TranscriptLifecycleState, TranscriptReplayView,
    TranscriptTurnHeader,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    decode_typed_recall_index, ConversationRecallManifest, ConversationTranscriptAuxManifest,
    ConversationTranscriptPageIndex, RecallIndexAddress, RecallIndexAddressKind, TypedRecallIndex,
};
use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::error::SqliteVerificationFinding;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{Mutation, WriteBatch};

use super::current_unix_secs;
use super::cursor::{fresh_keyring, TranscriptQueryKeyringV1};
use super::keyring_and_pages::{load_turn_items_in_snapshot, participation, visit_page_headers};
use super::keys::{
    catalog_head_key, catalog_state_key, keyring_key, CatalogAccumulator, TranscriptCatalogState,
};
use super::message_index::MessageIndexRow;

const MAINT_STAGE: &str = "transcript_domain_maintenance";

/// Verifies authoritative transcript manifests/pages/turns and verifies/rebuilds derived
/// catalog heads, catalog states, message index rows, and query keyrings.
pub(crate) struct TranscriptDomainMaintenanceHook;

fn finding(
    stage: &'static str,
    namespace: &'static str,
    derived_index: bool,
) -> SqliteVerificationFinding {
    SqliteVerificationFinding {
        stage,
        namespace: Some(namespace.to_string()),
        row_id: None,
        derived_index,
    }
}

fn list_all_keys(snap: &dyn StorageSnapshot, namespace: &str) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let chunk = snap.list_json_keys_prefix_window(namespace, "", after.as_deref(), 256)?;
        let done = chunk.len() < 256;
        if let Some(last) = chunk.last() {
            after = Some(last.clone());
        }
        keys.extend(chunk);
        if done {
            break;
        }
    }
    Ok(keys)
}

impl TranscriptDomainMaintenanceHook {
    pub(crate) fn verify_archive_transcript_domain(
        &self,
        snap: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        self.verify_domain_inner(snap, false)
    }

    fn verify_domain_inner(
        &self,
        snap: &dyn StorageSnapshot,
        require_query_keyring: bool,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        let mut findings = Vec::new();

        // 1. Verify authoritative ConversationRecallManifest <-> Pages <-> Settled Turns.
        let manifests_raw = snap.list_json_prefix(ConversationRecallManifest::NAMESPACE, "")?;
        let mut manifests = Vec::with_capacity(manifests_raw.len());
        let mut expected_page_count = 0u64;
        let mut expected_settled_turns = 0u64;
        let mut expected_catalog_heads: BTreeMap<String, ConversationCatalogHead> = BTreeMap::new();
        let mut settled_headers: Vec<TranscriptTurnHeader> = Vec::new();
        let mut active_spaces: BTreeSet<String> = BTreeSet::new();

        for (row_key, raw) in manifests_raw {
            let manifest =
                match decode_typed_recall_index::<ConversationRecallManifest>(&row_key, raw) {
                    Ok(m) => m,
                    Err(_) => {
                        findings.push(finding(
                            "invalid_conversation_recall_manifest",
                            ConversationRecallManifest::NAMESPACE,
                            false,
                        ));
                        continue;
                    }
                };
            let conv_key = match ConversationKey::new(
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.conversation_id,
            ) {
                Ok(k) => k,
                Err(_) => {
                    findings.push(finding(
                        "invalid_conversation_recall_manifest",
                        ConversationRecallManifest::NAMESPACE,
                        false,
                    ));
                    continue;
                }
            };
            expected_page_count = expected_page_count.saturating_add(manifest.page_count);
            expected_settled_turns = expected_settled_turns.saturating_add(manifest.turn_count);
            active_spaces.insert(manifest.memory_space_id.clone());

            let mut acc = CatalogAccumulator::default();
            let mut conv_headers = Vec::new();
            let mut page_failed = false;
            for pid in 0..manifest.page_count {
                if visit_page_headers(
                    &manifest,
                    &conv_key,
                    &manifest.mounted_subject_id,
                    pid,
                    |ns, k| snap.get_json(ns, k),
                    |h| conv_headers.push(h),
                )
                .is_err()
                {
                    findings.push(finding(
                        "invalid_transcript_page_closure",
                        ConversationTranscriptPageIndex::NAMESPACE,
                        false,
                    ));
                    page_failed = true;
                    break;
                }
            }
            if !page_failed {
                conv_headers.sort_by_key(|h| h.turn_seq);
                let mut seq_ok = true;
                for h in &conv_headers {
                    if acc.add_header(h).is_err() {
                        findings.push(finding(
                            "nonconsecutive_transcript_sequence",
                            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                            false,
                        ));
                        seq_ok = false;
                        break;
                    }
                }
                if seq_ok {
                    match acc.finish(&manifest, manifest.revision) {
                        Ok(expected_head) => {
                            let head_key =
                                catalog_head_key(&conv_key, &manifest.mounted_subject_id);
                            expected_catalog_heads.insert(head_key, expected_head);
                        }
                        Err(_) => findings.push(finding(
                            "invalid_catalog_accumulation",
                            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                            false,
                        )),
                    }
                    settled_headers.extend(conv_headers);
                }
            }
            manifests.push(manifest);
        }

        // Check for orphan pages or orphan settled turns (authoritative fault).
        let actual_page_count =
            snap.count_json_prefix(ConversationTranscriptPageIndex::NAMESPACE, "")? as u64;
        if actual_page_count != expected_page_count {
            findings.push(finding(
                "orphan_or_missing_transcript_page",
                ConversationTranscriptPageIndex::NAMESPACE,
                false,
            ));
        }
        let all_turns = snap.list_json_prefix(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, "")?;
        let mut actual_settled = 0u64;
        for (turn_key, raw) in all_turns {
            let Ok(hdr) = bm_core::compact_runtime::json::from_value::<TranscriptTurnHeader>(raw)
            else {
                findings.push(finding(
                    "invalid_transcript_turn_header",
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    false,
                ));
                continue;
            };
            if hdr.validate_header().is_err() || hdr.storage_key() != turn_key {
                findings.push(finding(
                    "invalid_transcript_turn_header",
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    false,
                ));
                continue;
            }
            if hdr.turn_phase.is_settled() {
                actual_settled = actual_settled.saturating_add(1);
            }
        }
        if actual_settled != expected_settled_turns {
            findings.push(finding(
                "orphan_settled_transcript_turn",
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                false,
            ));
        }

        // If authoritative layer is damaged, stop before derived checks.
        if findings.iter().any(|f| !f.derived_index) {
            return Ok(findings);
        }

        // 2. Derived checks: catalog heads, catalog states, query keyrings, and message index rows.
        let actual_head_keys = list_all_keys(snap, TRANSCRIPT_CATALOG_HEAD_NAMESPACE)?;
        if actual_head_keys.len() != expected_catalog_heads.len() {
            findings.push(finding(
                "catalog_head_count_mismatch",
                TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                true,
            ));
        }
        let mut scope_totals: BTreeMap<
            (String, String, Option<String>),
            (u64, u64, u64, u64, u64),
        > = BTreeMap::new();
        for (head_key, mut expected_head) in expected_catalog_heads {
            let stored_res = snap
                .get_json(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &head_key)
                .ok()
                .flatten()
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<ConversationCatalogHead>(v).ok()
                });
            let Some(stored) = stored_res else {
                findings.push(finding(
                    "missing_or_corrupt_catalog_head",
                    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                    true,
                ));
                continue;
            };
            // Preserve live disclosed_revision & generation when comparing derived catalog heads.
            expected_head.disclosed_revision = stored.disclosed_revision;
            expected_head.content_generation = stored.content_generation;
            expected_head.index_generation = stored.index_generation;
            if stored.validate().is_err() || stored != expected_head {
                findings.push(finding(
                    "catalog_head_drift",
                    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                    true,
                ));
            }
            let (act, any) = participation(&stored, TranscriptReplayView::HostUi);
            let (own_act, own_any) = participation(&stored, TranscriptReplayView::RawOwnerOnly);
            for ch in [None, Some(stored.key.channel_id.clone())] {
                let entry = scope_totals
                    .entry((
                        stored.key.memory_space_id.clone(),
                        stored.mounted_subject_id.clone(),
                        ch,
                    ))
                    .or_default();
                entry.0 += 1;
                entry.1 += u64::from(act);
                entry.2 += u64::from(any);
                entry.3 += u64::from(own_act);
                entry.4 += u64::from(own_any);
            }
        }

        let actual_state_keys = list_all_keys(snap, TRANSCRIPT_CATALOG_STATE_NAMESPACE)?;
        if actual_state_keys.len() != scope_totals.len() {
            findings.push(finding(
                "catalog_state_count_mismatch",
                TRANSCRIPT_CATALOG_STATE_NAMESPACE,
                true,
            ));
        }
        for ((space, subject, channel), totals) in &scope_totals {
            let sk = catalog_state_key(space, subject, channel.as_deref());
            let stored = snap
                .get_json(TRANSCRIPT_CATALOG_STATE_NAMESPACE, &sk)
                .ok()
                .flatten()
                .and_then(|v| {
                    bm_core::compact_runtime::json::from_value::<TranscriptCatalogState>(v).ok()
                });
            let valid = stored.is_some_and(|s| {
                s.validate(space, subject, channel.as_deref()).is_ok()
                    && (
                        s.entry_count,
                        s.active_count,
                        s.active_or_archived_count,
                        s.owner_active_count,
                        s.owner_active_or_archived_count,
                    ) == *totals
            });
            if !valid {
                findings.push(finding(
                    "catalog_state_drift",
                    TRANSCRIPT_CATALOG_STATE_NAMESPACE,
                    true,
                ));
            }
        }

        if require_query_keyring {
            let mut expected_keyring_keys = BTreeSet::new();
            for space in &active_spaces {
                let kk = keyring_key(space);
                expected_keyring_keys.insert(kk.clone());
                let valid = snap
                    .get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &kk)
                    .ok()
                    .flatten()
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(v)
                            .ok()
                    })
                    .is_some_and(|r| r.validate_for_memory_space(space).is_ok());
                if !valid {
                    findings.push(finding(
                        "missing_or_corrupt_query_keyring",
                        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                        true,
                    ));
                }
            }
            for kk in list_all_keys(snap, TRANSCRIPT_QUERY_KEYRING_NAMESPACE)? {
                if expected_keyring_keys.contains(&kk) {
                    continue;
                }
                let valid = snap
                    .get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &kk)
                    .ok()
                    .flatten()
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(v)
                            .ok()
                    })
                    .is_some_and(|r| {
                        r.validate_for_memory_space(&r.memory_space_id).is_ok()
                            && keyring_key(&r.memory_space_id) == kk
                    });
                if !valid {
                    findings.push(finding(
                        "corrupt_stray_query_keyring",
                        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                        true,
                    ));
                }
            }
        } else if !list_all_keys(snap, TRANSCRIPT_QUERY_KEYRING_NAMESPACE)?.is_empty() {
            findings.push(finding(
                "forbidden_query_keyring_in_archive",
                TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                false,
            ));
        }

        // Verify derived message index rows against authoritative settled turns + items + blobs.
        let repair_budget = TranscriptGovernanceBudget::for_profile(ProfileId::ServerLinuxDevFull);
        let mut expected_msg_count = 0usize;
        for hdr in &settled_headers {
            if hdr.item_count == 0 {
                continue;
            }
            let Ok(items) = load_turn_items_in_snapshot(snap, &hdr.mounted_subject_id, hdr) else {
                findings.push(finding(
                    "corrupt_turn_items",
                    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                    false,
                ));
                continue;
            };
            let Ok(expected_rows) = MessageIndexRow::for_turn_header_and_items_with_blobs(
                hdr,
                &items,
                &repair_budget,
                |bk| snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, bk),
            ) else {
                findings.push(finding(
                    "corrupt_turn_item_blobs",
                    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                    false,
                ));
                continue;
            };
            for expected in expected_rows {
                expected_msg_count += 1;
                let mk = expected.key();
                let actual = snap
                    .get_json(MESSAGE_INDEX_NAMESPACE, &mk)
                    .ok()
                    .flatten()
                    .and_then(|v| {
                        bm_core::compact_runtime::json::from_value::<MessageIndexRow>(v).ok()
                    });
                if !actual.is_some_and(|a| a.verify_against_expected(&expected).is_ok()) {
                    findings.push(finding(
                        "message_index_row_drift",
                        MESSAGE_INDEX_NAMESPACE,
                        true,
                    ));
                }
            }
        }
        let actual_msg_keys = list_all_keys(snap, MESSAGE_INDEX_NAMESPACE)?;
        if actual_msg_keys.len() != expected_msg_count {
            findings.push(finding(
                "message_index_count_mismatch",
                MESSAGE_INDEX_NAMESPACE,
                true,
            ));
        }

        // Verify bidirectional per-turn aux manifest membership for attrs and derived memory refs.
        let mut aux_targets: BTreeSet<(String, String)> = BTreeSet::new();
        for (aux_key, raw) in
            snap.list_json_prefix(ConversationTranscriptAuxManifest::NAMESPACE, "")?
        {
            match decode_typed_recall_index::<ConversationTranscriptAuxManifest>(&aux_key, raw) {
                Ok(aux) => {
                    for entry in aux.entries() {
                        aux_targets.insert((entry.namespace.clone(), entry.key.clone()));
                        let valid_target = entry.kind == RecallIndexAddressKind::Json
                            && snap
                                .get_json(&entry.namespace, &entry.key)?
                                .and_then(|doc| {
                                    RecallIndexAddress::json(
                                        &entry.namespace,
                                        &entry.key,
                                        entry.revision,
                                        entry.updated_at,
                                        &doc,
                                    )
                                    .ok()
                                })
                                .is_some_and(|expected| {
                                    expected.content_sha256 == entry.content_sha256
                                });
                        if !valid_target {
                            findings.push(finding(
                                "conversation_transcript_query_closure",
                                ConversationTranscriptAuxManifest::NAMESPACE,
                                false,
                            ));
                        }
                    }
                }
                Err(_) => findings.push(finding(
                    "conversation_transcript_query_closure",
                    ConversationTranscriptAuxManifest::NAMESPACE,
                    false,
                )),
            }
        }
        for aux_ns in [
            CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
            CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
        ] {
            for key in list_all_keys(snap, aux_ns)? {
                if !aux_targets.contains(&(aux_ns.to_string(), key)) {
                    findings.push(finding(
                        "conversation_transcript_query_closure",
                        aux_ns,
                        false,
                    ));
                }
            }
        }

        // Verify raw-deleted conversations do not retain stale legacy `session` projections.
        let mut erased_session_chats: BTreeSet<&str> = BTreeSet::new();
        let mut active_session_chats: BTreeSet<&str> = BTreeSet::new();
        for hdr in &settled_headers {
            let chat_id = hdr.session_chat_id();
            if chat_id.is_empty() {
                continue;
            }
            if hdr.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                erased_session_chats.insert(chat_id);
            } else {
                active_session_chats.insert(chat_id);
            }
        }
        for chat_id in erased_session_chats {
            if active_session_chats.contains(chat_id) {
                continue;
            }
            if snap
                .get_json("session", chat_id)?
                .is_some_and(|v| !matches!(v, Value::Array(arr) if arr.is_empty()))
            {
                findings.push(finding(
                    "erased_transcript_session_retained",
                    "session",
                    false,
                ));
            }
        }

        Ok(findings)
    }
}

impl DomainMaintenanceHook for TranscriptDomainMaintenanceHook {
    fn verify_domain(&self, snap: &dyn StorageSnapshot) -> Result<Vec<SqliteVerificationFinding>> {
        self.verify_domain_inner(snap, true)
    }

    fn plan_domain_repairs(&self, snap: &dyn StorageSnapshot) -> Result<Option<WriteBatch>> {
        // Never parse corrupt derived JSON values: only enumerate existing derived keys!
        let old_head_keys: BTreeSet<String> =
            list_all_keys(snap, TRANSCRIPT_CATALOG_HEAD_NAMESPACE)?
                .into_iter()
                .collect();
        let old_state_keys: BTreeSet<String> =
            list_all_keys(snap, TRANSCRIPT_CATALOG_STATE_NAMESPACE)?
                .into_iter()
                .collect();
        let old_msg_keys: BTreeSet<String> = list_all_keys(snap, MESSAGE_INDEX_NAMESPACE)?
            .into_iter()
            .collect();
        let old_keyring_keys: BTreeSet<String> =
            list_all_keys(snap, TRANSCRIPT_QUERY_KEYRING_NAMESPACE)?
                .into_iter()
                .collect();

        let manifests_raw = snap.list_json_prefix(ConversationRecallManifest::NAMESPACE, "")?;
        let mut new_heads: BTreeMap<String, Value> = BTreeMap::new();
        let mut new_states: BTreeMap<String, Value> = BTreeMap::new();
        let mut new_msgs: BTreeMap<String, Value> = BTreeMap::new();
        let mut new_keyrings: BTreeMap<String, Value> = BTreeMap::new();
        let mut scope_totals: BTreeMap<
            (String, String, Option<String>),
            (u64, u64, u64, u64, u64),
        > = BTreeMap::new();
        let mut active_spaces: BTreeSet<String> = BTreeSet::new();
        let repair_budget = TranscriptGovernanceBudget::for_profile(ProfileId::ServerLinuxDevFull);
        let now = current_unix_secs().max(1);

        let mut total_rebuilt_turns = 0u64;
        for (row_key, raw) in manifests_raw {
            let manifest = decode_typed_recall_index::<ConversationRecallManifest>(&row_key, raw)?;
            let conv_key = ConversationKey::new(
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.conversation_id,
            )?;
            active_spaces.insert(manifest.memory_space_id.clone());
            let mut conv_headers = Vec::new();
            for pid in 0..manifest.page_count {
                visit_page_headers(
                    &manifest,
                    &conv_key,
                    &manifest.mounted_subject_id,
                    pid,
                    |ns, k| snap.get_json(ns, k),
                    |h| conv_headers.push(h),
                )?;
            }
            conv_headers.sort_by_key(|h| h.turn_seq);
            let mut acc = CatalogAccumulator::default();
            for hdr in &conv_headers {
                acc.add_header(hdr)?;
                total_rebuilt_turns += 1;
                if hdr.item_count > 0 {
                    let items = load_turn_items_in_snapshot(snap, &hdr.mounted_subject_id, hdr)?;
                    for row in MessageIndexRow::for_turn_header_and_items_with_blobs(
                        hdr,
                        &items,
                        &repair_budget,
                        |bk| snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, bk),
                    )? {
                        let mk = row.key();
                        let val = serde_json::to_value(&row)
                            .map_err(|e| Error::config(MAINT_STAGE, e.to_string()))?;
                        new_msgs.insert(mk, val);
                    }
                }
            }
            let head = acc.finish(&manifest, manifest.revision)?;
            let (act, any) = participation(&head, TranscriptReplayView::HostUi);
            let (own_act, own_any) = participation(&head, TranscriptReplayView::RawOwnerOnly);
            for ch in [None, Some(head.key.channel_id.clone())] {
                let entry = scope_totals
                    .entry((
                        head.key.memory_space_id.clone(),
                        head.mounted_subject_id.clone(),
                        ch,
                    ))
                    .or_default();
                entry.0 += 1;
                entry.1 += u64::from(act);
                entry.2 += u64::from(any);
                entry.3 += u64::from(own_act);
                entry.4 += u64::from(own_any);
            }
            let hk = catalog_head_key(&head.key, &head.mounted_subject_id);
            let hv = serde_json::to_value(&head)
                .map_err(|e| Error::config(MAINT_STAGE, e.to_string()))?;
            new_heads.insert(hk, hv);
        }

        // Verify zero orphan settled turns before publishing derived rebuild.
        let mut actual_settled = 0u64;
        for (_, v) in snap.list_json_prefix(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, "")? {
            let hdr: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(v)
                .map_err(|e| Error::config(MAINT_STAGE, e.to_string()))?;
            if hdr.turn_phase.is_settled() {
                actual_settled = actual_settled.saturating_add(1);
            }
        }
        if total_rebuilt_turns != actual_settled {
            return Err(Error::config(MAINT_STAGE, "orphan canonical transcript"));
        }

        for ((space, subject, channel), totals) in scope_totals {
            let state = TranscriptCatalogState {
                memory_space_id: space.clone(),
                mounted_subject_id: subject.clone(),
                channel_id: channel.clone(),
                revision: 1,
                disclosed_revision: 1,
                entry_count: totals.0,
                active_count: totals.1,
                active_or_archived_count: totals.2,
                owner_active_count: totals.3,
                owner_active_or_archived_count: totals.4,
            };
            state.validate(&space, &subject, channel.as_deref())?;
            let sk = catalog_state_key(&space, &subject, channel.as_deref());
            let sv = serde_json::to_value(&state)
                .map_err(|e| Error::config(MAINT_STAGE, e.to_string()))?;
            new_states.insert(sk, sv);
        }

        for space in active_spaces {
            let kk = keyring_key(&space);
            let ring = fresh_keyring(&space, now)?;
            let rv = serde_json::to_value(&ring)
                .map_err(|e| Error::config(MAINT_STAGE, e.to_string()))?;
            new_keyrings.insert(kk, rv);
        }

        // Emit PutJson for rebuilt keys and DeleteJson ONLY for stale keys absent from rebuilt set.
        let mut batch = WriteBatch::new(format!("transcript-derived-repair:{now}"));
        for (ns, old_keys, new_map) in [
            (
                TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                &old_head_keys,
                &new_heads,
            ),
            (
                TRANSCRIPT_CATALOG_STATE_NAMESPACE,
                &old_state_keys,
                &new_states,
            ),
            (MESSAGE_INDEX_NAMESPACE, &old_msg_keys, &new_msgs),
            (
                TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                &old_keyring_keys,
                &new_keyrings,
            ),
        ] {
            for old_k in old_keys {
                if !new_map.contains_key(old_k) {
                    batch.mutations.push(Mutation::DeleteJson {
                        namespace: ns.to_string(),
                        key: old_k.clone(),
                    });
                }
            }
            for (k, v) in new_map {
                batch.mutations.push(Mutation::PutJson {
                    namespace: ns.to_string(),
                    key: k.clone(),
                    value: v.clone(),
                });
            }
        }
        if batch.mutations.is_empty() {
            Ok(None)
        } else {
            Ok(Some(batch))
        }
    }
}
