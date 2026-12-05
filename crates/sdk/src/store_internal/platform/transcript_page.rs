//! The transcript reader and offline maintenance prove the same links from a
//! session head through its numbered pages to canonical turn bodies.
use super::*;

pub(crate) const STAGE: &str = "conversation_transcript_page";

pub(super) fn storage_key(key: &ConversationKey, subject: &str, page_id: u64) -> Result<String> {
    super::super::recall_index::recall_index_physical_key(
        ConversationTranscriptPageIndex::KIND,
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            &StorePlatform::conversation_page_id(page_id),
        ],
    )
}

/// Visit one turn at a time. Coverage uses at most the fixed number of slots
/// in a transcript page, even if records contain large messages.
pub(crate) fn visit(
    head: &ConversationRecallManifest,
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
    mut on_turn: impl FnMut(TranscriptTurnRecord),
) -> Result<()> {
    if page_id >= head.page_count
        || head.memory_space_id != key.memory_space_id
        || head.channel_id != key.channel_id
        || head.conversation_id != key.conversation_id
        || head.mounted_subject_id != subject
    {
        return Err(Error::config(
            STAGE,
            "requested page is outside the conversation head",
        ));
    }
    let address = storage_key(key, subject, page_id)?;
    let value = read(ConversationTranscriptPageIndex::NAMESPACE, &address)?
        .ok_or_else(|| Error::config(STAGE, "conversation head references a missing page"))?;
    let page = decode_typed_recall_index::<ConversationTranscriptPageIndex>(&address, value)?;
    if page.memory_space_id != key.memory_space_id
        || page.channel_id != key.channel_id
        || page.conversation_id != key.conversation_id
        || page.mounted_subject_id != subject
        || page.page_id != StorePlatform::conversation_page_id(page_id)
    {
        return Err(Error::config(
            STAGE,
            "page scope differs from the conversation head",
        ));
    }
    let expected_count = if page_id == head.active_page_id {
        head.active_page_entry_count
    } else {
        CONVERSATION_TRANSCRIPT_PAGE_SIZE
    };
    if page.entries.len() != expected_count {
        return Err(Error::config(
            STAGE,
            "page entry count differs from the conversation head",
        ));
    }
    let first = page_id
        .checked_mul(CONVERSATION_TRANSCRIPT_PAGE_SIZE as u64)
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| Error::config_code(STAGE, "page_sequence_overflow"))?;
    let mut seen = [false; CONVERSATION_TRANSCRIPT_PAGE_SIZE];
    for entry in page.entries {
        if entry.kind != RecallIndexAddressKind::Json
            || entry.namespace != "conversation_transcript"
        {
            return Err(Error::config(STAGE, "page contains a non-transcript owner"));
        }
        let value = read(&entry.namespace, &entry.key)?
            .ok_or_else(|| Error::config(STAGE, "indexed transcript owner is missing"))?;
        let expected = RecallIndexAddress::json(
            &entry.namespace,
            &entry.key,
            entry.revision,
            entry.updated_at,
            &value,
        )?;
        let record = bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value)
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        record.validate_canonical_intake()?;
        if expected.content_sha256 != entry.content_sha256
            || record.key != *key
            || record.subject != subject
            || transcript_turn_storage_key(key, subject, &record.turn_id) != entry.key
        {
            return Err(Error::config(
                STAGE,
                "transcript owner binding differs from its page",
            ));
        }
        let slot = record
            .sequence
            .checked_sub(first)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| seen[..expected_count].get_mut(n))
            .ok_or_else(|| Error::config(STAGE, "page contains a sequence gap or duplicate"))?;
        if std::mem::replace(slot, true) {
            return Err(Error::config(
                STAGE,
                "page contains a sequence gap or duplicate",
            ));
        }
        on_turn(record);
    }
    Ok(())
}

/// The overlap with retained Session, attr and continuity authorities must be
/// empty following raw deletion. The caller obtains attr ownership from its
/// already checked reverse membership.
pub(crate) fn verify_raw_deleted(
    record: &TranscriptTurnRecord,
    has_attr: impl FnOnce(&str, &str) -> Result<bool>,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    if record.lifecycle_state != TranscriptLifecycleState::RawDeleted {
        return Ok(());
    }
    let message_ids = record
        .input_messages
        .iter()
        .chain(record.assistant_messages.iter().map(|item| &item.message))
        .map(|message| message.message_id.as_str())
        .collect::<HashSet<_>>();
    if let Some(value) = read("session", &record.session_chat_id)? {
        let session = bm_core::compact_runtime::json::from_value::<Vec<SessionMessage>>(value)
            .map_err(|error| {
                Error::config(
                    "conversation_transcript_raw_deleted_closure",
                    error.to_string(),
                )
            })?;
        if session.iter().any(|message| {
            message_ids.contains(message.message_id.as_str()) && !message.content.is_empty()
        }) {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still has session text",
            ));
        }
    }
    let aux_key = ConversationTranscriptAuxManifest::build(
        1,
        &record.key.memory_space_id,
        &record.subject,
        &record.key.channel_id,
        &record.key.conversation_id,
        &record.turn_id,
        std::iter::empty(),
    )?
    .physical_key;
    if let Some(value) = read(ConversationTranscriptAuxManifest::NAMESPACE, &aux_key)? {
        let aux =
            bm_core::compact_runtime::json::from_value::<ConversationTranscriptAuxManifest>(value)
                .map_err(|error| {
                    Error::config(
                        "conversation_transcript_raw_deleted_closure",
                        error.to_string(),
                    )
                })?;
        if aux
            .entries
            .iter()
            .any(|entry| entry.namespace == "conversation_transcript_attr")
        {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still indexes attrs",
            ));
        }
    }
    let prefix = transcript_attr_storage_key_prefix(&record.key, &record.subject);
    if has_attr(&prefix, &record.turn_id)? {
        return Err(Error::config(
            "conversation_transcript_raw_deleted_closure",
            "raw-deleted transcript still owns attr text",
        ));
    }
    let swc_key = bm_core::memory::subject_working_continuity_key(
        &record.key.memory_space_id,
        &record.subject,
    );
    if let Some(swc_val) = read(
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
        &swc_key,
    )? {
        let swc = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::SubjectWorkingContinuityV1,
        >(swc_val)
        .map_err(|e| Error::config("conversation_transcript_raw_deleted_closure", e.to_string()))?;
        if swc.pulses.iter().any(|p| {
            p.source_channel_id == record.key.channel_id
                && p.source_conversation_id == record.key.conversation_id
                && p.source_turn_id == record.turn_id
        }) {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still has subject working continuity pulse",
            ));
        }
    }
    Ok(())
}

pub(crate) fn verify_attr_membership(
    attr: &TranscriptAttrEnvelope,
    subject: &str,
    key: &str,
    value: &serde_json::Value,
    read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    let target = (&attr.target.key, &attr.target.turn_id);
    if transcript_attr_storage_key(target.0, subject, attr) != key {
        return Err(Error::config_code(stage, "noncanonical_transcript_attr"));
    }
    let member = RecallIndexAddress::json(
        "conversation_transcript_attr",
        key,
        1,
        attr.updated_at,
        value,
    )?;
    verify_aux_member(target.0, subject, target.1, &member, read)
}

pub(crate) fn verify_derived_membership(
    key: &str,
    value: &serde_json::Value,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_derived_ref";
    let derived: DerivedMemoryRef = bm_core::compact_runtime::json::from_value(value.clone())
        .map_err(|error| Error::config(stage, error.to_string()))?;
    let target = ConversationKey::new(
        &derived.source.memory_space_id,
        &derived.source.channel_id,
        &derived.source.conversation_id,
    )?;
    let subject = exact_derived_owner_subject(&derived)?;
    validate_derived_ref_matches_key(&target, &derived)?;
    if transcript_derived_ref_storage_key(&target, subject, &derived)? != key {
        return Err(Error::config_code(stage, "noncanonical_derived_ref"));
    }
    let owner_key = transcript_turn_storage_key(&target, subject, &derived.source.turn_id);
    let owner = read("conversation_transcript", &owner_key)?
        .ok_or_else(|| Error::config_code(stage, "missing_source_turn"))?;
    let owner: TranscriptTurnRecord = bm_core::compact_runtime::json::from_value(owner)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    if owner.subject != subject || owner.key != target || owner.turn_id != derived.source.turn_id {
        return Err(Error::config_code(stage, "foreign_source_turn"));
    }
    let member = RecallIndexAddress::json(
        "conversation_transcript_derived_ref",
        key,
        1,
        derived.created_at,
        value,
    )?;
    verify_aux_member(&target, subject, &derived.source.turn_id, &member, read)
}

fn verify_aux_member(
    owner: &ConversationKey,
    subject: &str,
    turn: &str,
    member: &RecallIndexAddress,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    let key = ConversationTranscriptAuxManifest::build(
        1,
        &owner.memory_space_id,
        subject,
        &owner.channel_id,
        &owner.conversation_id,
        turn,
        std::iter::empty(),
    )?
    .physical_key;
    let value = read(ConversationTranscriptAuxManifest::NAMESPACE, &key)?
        .ok_or_else(|| Error::config_code(stage, "missing_transcript_aux_membership"))?;
    let aux =
        bm_core::compact_runtime::json::from_value::<ConversationTranscriptAuxManifest>(value)
            .map_err(|e| Error::config(stage, e.to_string()))?;
    let mut matches = aux.entries.iter().filter(|entry| {
        entry.kind == member.kind && entry.namespace == member.namespace && entry.key == member.key
    });
    if !matches
        .next()
        .is_some_and(|entry| entry.content_sha256 == member.content_sha256)
        || matches.next().is_some()
    {
        return Err(Error::config_code(
            stage,
            "invalid_transcript_aux_membership",
        ));
    }
    Ok(())
}
