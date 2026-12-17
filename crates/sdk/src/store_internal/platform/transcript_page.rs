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

/// Visit one settled turn header at a time without loading `conversation_transcript_item`.
pub(crate) fn visit_headers(
    head: &ConversationRecallManifest,
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
    mut on_header: impl FnMut(bm_core::memory::TranscriptTurnHeader),
) -> Result<()> {
    use crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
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
            || entry.namespace != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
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
        let header = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::TranscriptTurnHeader,
        >(value)
        .map_err(|e| Error::config(STAGE, e.to_string()))?;
        header.validate_header()?;
        if expected.content_sha256 != entry.content_sha256
            || header.turn_phase.is_open()
            || header.key != *key
            || header.mounted_subject_id != subject
            || header.storage_key() != entry.key
        {
            return Err(Error::config(
                STAGE,
                "transcript owner binding differs from its page",
            ));
        }
        let slot = header
            .turn_seq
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
        on_header(header);
    }
    Ok(())
}

/// The overlap with retained Session, attr and continuity authorities must be
/// empty following raw deletion. The caller obtains attr ownership from its
/// already checked reverse membership.
pub(crate) fn verify_raw_deleted_header(
    header: &bm_core::memory::TranscriptTurnHeader,
    has_attr: impl FnOnce(&str, &str) -> Result<bool>,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    if header.lifecycle_state != TranscriptLifecycleState::RawDeleted {
        return Ok(());
    }
    let aux_key = ConversationTranscriptAuxManifest::build(
        1,
        &header.key.memory_space_id,
        &header.mounted_subject_id,
        &header.key.channel_id,
        &header.key.conversation_id,
        &header.turn_id,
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
    let prefix = transcript_attr_storage_key_prefix(&header.key, &header.mounted_subject_id);
    if has_attr(&prefix, &header.turn_id)? {
        return Err(Error::config(
            "conversation_transcript_raw_deleted_closure",
            "raw-deleted transcript still owns attr text",
        ));
    }
    let swc_key = bm_core::memory::subject_working_continuity_key(
        &header.key.memory_space_id,
        &header.mounted_subject_id,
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
            p.source_channel_id == header.key.channel_id
                && p.source_conversation_id == header.key.conversation_id
                && p.source_turn_id == header.turn_id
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
    let owner_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
        &target,
        subject,
        &derived.source.turn_id,
    );
    let owner = read(
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &owner_key,
    )?
    .ok_or_else(|| Error::config_code(stage, "missing_source_turn"))?;
    let owner: bm_core::memory::TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(owner)
            .map_err(|error| Error::config(stage, error.to_string()))?;
    if owner.turn_phase.is_open()
        || owner.mounted_subject_id != subject
        || owner.key != target
        || owner.turn_id != derived.source.turn_id
    {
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
