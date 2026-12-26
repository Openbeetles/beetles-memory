//! Verify cross-row invariants on one pinned SQLite snapshot. Visit each
//! address once and follow its declared dependencies through indexed lookups.
use super::*;
use crate::store_internal::{
    error::SqliteVerificationReport, platform::governance_snapshot, procedural_selection, schema,
    transaction, transcript_query,
};

const STAGE: &str = "sqlite_store_verify";
pub(super) const UNVERIFIED_DOMAIN: &str = "sqlite_verification_closure_budget";

/// Called only after the physical pass established bounded per-row sizes.
pub(super) fn inspect(
    db: &Connection,
    capacity: StoreCapacityBudget,
    governed: &bm_core::budget::GovernedStateRuntimeBudget,
    report: &mut SqliteVerificationReport,
) -> Result<bool> {
    let mut complete = true;
    let mut unverified = BTreeSet::new();
    for table in ["bm_kv", "bm_blob"] {
        let sql = if table == "bm_kv" {
            "SELECT rowid,namespace,key,value_json FROM bm_kv ORDER BY rowid"
        } else {
            "SELECT rowid,namespace,key,NULL FROM bm_blob ORDER BY rowid"
        };
        let mut stmt = db.prepare(sql).map_err(io)?;
        let mut rows = stmt.query([]).map_err(io)?;
        while let Some(row) = rows.next().map_err(io)? {
            let row_id = row.get(0).map_err(io)?;
            let ns = row
                .get_ref(1)
                .map_err(io)?
                .as_str()
                .map_err(|e| Error::storage(STAGE, e))?;
            let key = row
                .get_ref(2)
                .map_err(io)?
                .as_str()
                .map_err(|e| Error::storage(STAGE, e))?;
            let status = if table == "bm_blob" {
                // The first pass validated all blob addresses and payloads.
                // Daily/memory owners are checked by their recall addresses.
                if ns == crate::store_internal::perception::PERCEPTION_MEDIA_NAMESPACE {
                    crate::store_internal::perception::verify_media_owner(key, |episode| {
                        cell::json(
                            db,
                            crate::store_internal::perception::PERCEPTION_EPISODE_NAMESPACE,
                            episode,
                            capacity.snapshot_max_bytes,
                            STAGE,
                        )
                    })
                    .map(|()| true)
                } else if ns
                    == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
                {
                    verify_transcript_blob_owner(db, capacity.snapshot_max_bytes, key)
                } else {
                    Ok(matches!(
                        ns,
                        "state_fs" | "daily" | "memory" | schema::GENERIC_SKILL_BLOB_NAMESPACE
                    ))
                }
            } else {
                let raw = row
                    .get_ref(3)
                    .map_err(io)?
                    .as_str()
                    .map_err(|e| Error::storage(STAGE, e))?;
                match serde_json::from_str(raw) {
                    Ok(value) => check_row(db, capacity, ns, key, value, raw.len()),
                    Err(_) => continue, // The admission pass already recorded this row.
                }
            };
            match status {
                Ok(true) => (),
                Ok(false) => {
                    let registered = schema::store_json_namespaces()
                        .chain(schema::store_blob_namespaces())
                        .find(|name| *name == ns);
                    if unverified.insert(registered) {
                        verify::finding(report, UNVERIFIED_DOMAIN, Some(ns), Some(row_id), false);
                    }
                    complete = false;
                }
                Err(e @ (Error::Storage { .. } | Error::Io { .. })) => return Err(e),
                Err(e) if e.stage() == UNVERIFIED_DOMAIN => {
                    complete = false;
                    verify::finding(report, UNVERIFIED_DOMAIN, Some(ns), Some(row_id), false);
                }
                Err(e) => verify::finding(
                    report,
                    e.stage(),
                    Some(ns),
                    Some(row_id),
                    transcript_query::transcript_query_namespace_is_derived(ns)
                        || ns == transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                ),
            }
        }
    }
    let soul_complete = soul_scope::verify(db, capacity, report)?;
    let visual_complete = verify_perception::inspect(db, capacity, report)?;
    let factual_complete = verify_factual::inspect(db, capacity, governed, report)?;
    let learning_complete = verify_learning::inspect(db, capacity, governed, report)?;
    Ok(complete && soul_complete && visual_complete && factual_complete && learning_complete)
}

fn check_row(
    db: &Connection,
    capacity: StoreCapacityBudget,
    ns: &str,
    key: &str,
    value: Value,
    stored_bytes: usize,
) -> Result<bool> {
    let bytes_left = capacity
        .snapshot_max_bytes
        .saturating_sub(ns.len() + key.len() + stored_bytes);
    let read_json = |n: &str, k: &str| {
        cell::json_with_size(db, n, k, bytes_left, STAGE, cell::VerificationImage::full)
            .map(|row| row.map(|(_, value)| value))
    };
    crate::store_internal::procedural_feedback::source_dependents::verify_source_row(
        ns,
        key,
        &value,
        true,
        &mut cell::proof_reader(db, capacity.kv_max_entries.saturating_sub(1), bytes_left),
    )?;
    if governance_snapshot::owns(ns) {
        if ns == bm_core::memory::POST_TURN_GOVERNANCE_JOB_NAMESPACE {
            let job = bm_core::compact_runtime::json::from_value_ref(&value).map_err(|_| {
                Error::config_code(governance_snapshot::STAGE, "invalid_governance_job")
            })?;
            crate::store_internal::agent_tool_experience::verify_stored_governance_method(
                &job, read_json,
            )?;
        }
        governance_snapshot::verify(ns, key, value, read_json)?;
        return Ok(true);
    }
    if schema::is_subject_soul_protected_json_namespace(ns)
        || schema::is_relationship_source_protected_json_namespace(ns)
        || verify_perception::owns(ns)
        || verify_factual::owns(ns)
        || verify_learning::owns(ns)
        || ns == schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE
    {
        return Ok(true); // Dedicated shared graphs are checked by memory space.
    }
    if transaction::is_recall_manifest(ns) {
        transaction::verify_recall_manifest(ns, key, &value, read_json, |n, k| {
            cell::blob_with_limit(db, n, k, bytes_left, STAGE, cell::VerificationImage::full)
        })?;
        return Ok(true);
    }
    match ns {
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|_| Error::config_code(STAGE, "invalid_transcript"))?;
            header.validate_header()?;
            if bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &header.key,
                &header.mounted_subject_id,
                &header.turn_id,
            ) != key
            {
                return Err(Error::config_code(STAGE, "misplaced_transcript_turn"));
            }
            if header.turn_phase.is_settled() {
                crate::store_internal::platform::transcript_page::verify_raw_deleted_header(
                    &header,
                    |prefix, turn| {
                        // Canonical attribute keys append sixteen lowercase hex digits.
                        let upper = format!("{prefix}g");
                        db.query_row("SELECT EXISTS(SELECT 1 FROM bm_kv WHERE namespace='conversation_transcript_attr'
                       AND key>=?1 AND key<?2 AND CASE WHEN json_valid(value_json) THEN value_json ->> '$.target.turn_id' END=?3)",
                       params![prefix,upper,turn],|r|r.get(0)).map_err(io)
                    },
                    read_json,
                )?;
                let mut image = BTreeMap::new();
                if let Some(receipt) = header
                    .learning_evidence
                    .as_ref()
                    .and_then(|e| e.selection_receipt.as_ref())
                {
                    let authority =
                        procedural_selection::authority_key(&receipt.identity.memory_space_id);
                    if let Some(v) = read_json(procedural_selection::NAMESPACE, &authority)? {
                        image.insert((procedural_selection::NAMESPACE.to_owned(), authority), v);
                    }
                }
                image.insert((ns.to_owned(), key.to_owned()), value);
                procedural_selection::validate_store_image(&image)?;
            }
        }
        procedural_selection::NAMESPACE => {
            procedural_selection::validate_store_image(&BTreeMap::from([(
                (ns.to_owned(), key.to_owned()),
                value,
            )]))?;
        }
        "conversation_transcript_derived_ref" => {
            crate::store_internal::platform::transcript_page::verify_derived_membership(
                key, &value, read_json,
            )?;
        }
        "conversation_transcript_attr" => {
            use bm_core::memory::{TranscriptAttrEnvelope, TranscriptTurnHeader};
            let invalid = || {
                Error::config_code(
                    "conversation_transcript_query_closure",
                    "invalid_attr_owner",
                )
            };
            let attr: TranscriptAttrEnvelope =
                bm_core::compact_runtime::json::from_value_ref(&value).map_err(|_| invalid())?;
            attr.validate()?;
            let id = schema::recall_owner_scope_binding_key("json", ns, key)?;
            let binding: schema::RecallOwnerScopeBinding = serde_json::from_value(
                read_json(schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &id)?
                    .ok_or_else(invalid)?,
            )
            .map_err(|_| invalid())?;
            let target = &attr.target;
            let owner_key = TranscriptTurnHeader::storage_key_for(
                &target.key,
                &binding.mounted_subject_id,
                &target.turn_id,
            );
            let header: TranscriptTurnHeader = serde_json::from_value(
                read_json(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &owner_key,
                )?
                .ok_or_else(invalid)?,
            )
            .map_err(|_| invalid())?;
            if header.key != target.key
                || header.turn_id != target.turn_id
                || header.mounted_subject_id != binding.mounted_subject_id
            {
                return Err(invalid());
            }
            crate::store_internal::platform::transcript_page::verify_attr_membership(
                &attr,
                &header.mounted_subject_id,
                key,
                &value,
                read_json,
            )?;
        }
        transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE => {
            let ring: transcript_query::TranscriptQueryKeyringV1 = serde_json::from_value(value)
                .map_err(|_| {
                    Error::config_code(transcript_index::STAGE, "invalid_query_keyring")
                })?;
            ring.validate_for_memory_space(&ring.memory_space_id)?;
            if transcript_query::keyring_key(&ring.memory_space_id) != key {
                return Err(Error::config_code(
                    transcript_index::STAGE,
                    "misplaced_query_keyring",
                ));
            }
        }
        transcript_query::TRANSCRIPT_CATALOG_STATE_NAMESPACE => {
            let state: transcript_query::TranscriptCatalogState = serde_json::from_value(value)
                .map_err(|_| {
                    Error::config_code(transcript_index::STAGE, "invalid_catalog_state")
                })?;
            if state.entry_count == 0 {
                return Err(Error::config_code(
                    transcript_index::STAGE,
                    "orphan_catalog_state",
                ));
            }
        }
        // The native source/page, catalog, message and posting passes check
        // both directions. The schema pass proves the remaining local rows.
        transcript_query::TRANSCRIPT_CATALOG_HEAD_NAMESPACE
        | crate::store_internal::message_index::NAMESPACE
        | schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE
        | bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE
        | bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE
        | bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE
        | crate::store_internal::platform::subject_authority::NAMESPACE
        | crate::store_internal::compaction::CHECKPOINT
        | crate::store_internal::compaction::GOVERNANCE
        | "long_term_extraction_state"
        | crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE
        | crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
        | crate::store_internal::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE => (),
        _ => {
            return Ok(schema::STORE_JSON_NAMESPACE_REGISTRY.iter().any(|c| {
                c.namespace == ns
                    && matches!(
                        c.decoder_kind,
                        schema::StoreJsonDecoderKind::OpaqueExisting
                            | schema::StoreJsonDecoderKind::GenericSkillMeta
                    )
            }))
        }
    }
    Ok(true)
}

fn verify_transcript_blob_owner(db: &Connection, max_bytes: usize, blob_key: &str) -> Result<bool> {
    let Some(parsed) =
        crate::store_internal::unified_transcript::parse_transcript_blob_key(blob_key)
    else {
        return Err(Error::config_code(
            STAGE,
            "invalid_conversation_transcript_blob_key",
        ));
    };
    let turn_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
        &parsed.key,
        &parsed.subject_id,
        &parsed.turn_id,
    );
    let Some(raw_header) = cell::json(
        db,
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &turn_key,
        max_bytes,
        STAGE,
    )?
    else {
        return Err(Error::config_code(STAGE, "orphan_transcript_blob"));
    };
    let header: bm_core::memory::TranscriptTurnHeader = serde_json::from_value(raw_header)
        .map_err(|_| Error::config_code(STAGE, "invalid_transcript_blob_owner_header"))?;
    if header.lifecycle_state == bm_core::memory::TranscriptLifecycleState::RawDeleted
        || header.redaction_state == bm_core::memory::TranscriptRedactionState::RawDeleted
    {
        return Err(Error::config_code(
            STAGE,
            "raw_deleted_transcript_blob_retained",
        ));
    }
    if header.item_count == 0 {
        return Err(Error::config_code(STAGE, "orphan_transcript_blob"));
    }
    let start_key = bm_core::memory::TranscriptItemRecord::storage_key_for(
        &parsed.key,
        &parsed.subject_id,
        header.first_item_seq,
    );
    let end_key = bm_core::memory::TranscriptItemRecord::storage_key_for(
        &parsed.key,
        &parsed.subject_id,
        header.last_item_seq,
    );
    let mut stmt = db
        .prepare_cached(
            "SELECT value_json FROM bm_kv
             WHERE namespace=?1 AND key>=?2 AND key<=?3",
        )
        .map_err(io)?;
    let mut rows = stmt
        .query(params![
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            start_key,
            end_key
        ])
        .map_err(io)?;
    let mut matched_item: Option<bm_core::memory::TranscriptItemRecord> = None;
    while let Some(r) = rows.next().map_err(io)? {
        let raw_str = r
            .get_ref(0)
            .map_err(io)?
            .as_str()
            .map_err(|e| Error::storage(STAGE, e))?;
        if let Ok(item) = serde_json::from_str::<bm_core::memory::TranscriptItemRecord>(raw_str) {
            if item.item_id == parsed.item_id && item.turn_id == parsed.turn_id {
                matched_item = Some(item);
                break;
            }
        }
    }
    let Some(item) = matched_item else {
        return Err(Error::config_code(STAGE, "orphan_transcript_blob"));
    };
    if item.lifecycle_state == bm_core::memory::TranscriptLifecycleState::RawDeleted
        || item.redaction_state == bm_core::memory::TranscriptRedactionState::RawDeleted
    {
        return Err(Error::config_code(
            STAGE,
            "raw_deleted_transcript_blob_retained",
        ));
    }
    let Some((_, expected_len, expected_sha)) = item.blob_metadata_for_key(blob_key) else {
        return Err(Error::config_code(STAGE, "orphan_transcript_blob"));
    };
    let blob_bytes: Vec<u8> = db
        .prepare_cached("SELECT value_blob FROM bm_blob WHERE namespace=?1 AND key=?2")
        .and_then(|mut st| {
            st.query_row(
                params![
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                    blob_key
                ],
                |r| r.get(0),
            )
        })
        .map_err(io)?;
    use sha2::{Digest, Sha256};
    let actual_sha = format!("{:x}", Sha256::digest(&blob_bytes));
    if blob_bytes.len() as u64 != expected_len || actual_sha != expected_sha {
        return Err(Error::config_code(STAGE, "transcript_blob_digest_mismatch"));
    }
    Ok(true)
}

fn io(error: rusqlite::Error) -> Error {
    Error::storage(STAGE, error)
}
