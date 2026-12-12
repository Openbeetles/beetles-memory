use super::*;

pub(super) fn materialize_transcript_window(
    context: &mut RecallImmutableReadContext<'_>,
    conversation_key: &ConversationKey,
    scope: &bm_core::memory::PrivateFactScope,
) -> Result<Option<String>> {
    let mounted_subject_id = scope.mounted().subject_id.as_str();
    let memory_space_id = conversation_key.memory_space_id.as_str();
    let channel_id = conversation_key.channel_id.as_str();
    let conversation_id = conversation_key.conversation_id.as_str();
    let conversation_root = ConversationRecallManifest::build(
        1,
        memory_space_id,
        mounted_subject_id,
        channel_id,
        conversation_id,
        0,
        0,
    )?
    .physical_key;
    let conversation_manifest = context
        .read_json_value(ConversationRecallManifest::NAMESPACE, &conversation_root)?
        .map(|value| {
            decode_typed_recall_index::<ConversationRecallManifest>(&conversation_root, value)
        })
        .transpose()?;
    let catalog =
        context.materialize_transcript_catalog_head(conversation_key, mounted_subject_id)?;
    if let Some(catalog) = catalog.as_ref() {
        catalog.validate()?;
    }
    if !match (&conversation_manifest, &catalog) {
        (None, None) => true,
        (Some(manifest), Some(head)) => {
            &head.key == conversation_key
                && head.mounted_subject_id == mounted_subject_id
                && head.revision == manifest.revision
                && head.head_digest == manifest.head_digest
        }
        _ => false,
    } {
        return Err(Error::config(
            "production_recall_materialize",
            "conversation and catalog heads do not match",
        ));
    }
    if catalog
        .as_ref()
        .is_some_and(|head| !head.may_contain(scope))
    {
        return Ok(None);
    }
    let mut latest_visible_chat = None;
    let visible_limit = catalog.as_ref().map_or(0, |head| {
        head.recent_visible_message_limit(
            TranscriptReplayView::ModelContext,
            bm_core::memory::MAX_SESSION_ENTRIES,
        )
    });
    if let Some(index) = conversation_manifest {
        if index.memory_space_id != memory_space_id
            || index.mounted_subject_id != mounted_subject_id
            || index.channel_id != channel_id
            || index.conversation_id != conversation_id
        {
            return Err(Error::config(
                "production_recall_materialize",
                "conversation manifest scope differs from the mounted runtime",
            ));
        }
        let mut visible_messages = 0;
        for page_id in (0..index.page_count).rev() {
            if visible_messages >= visible_limit {
                break;
            }

            let page_id = format!("{page_id:020}");
            let page_root = ConversationTranscriptPageIndex::build(
                1,
                memory_space_id,
                mounted_subject_id,
                channel_id,
                conversation_id,
                &page_id,
                std::iter::empty(),
            )?
            .physical_key;
            let page = context
                .materialize_typed_index::<ConversationTranscriptPageIndex>(&page_root)?
                .ok_or_else(|| {
                    Error::config(
                        "production_recall_materialize",
                        "conversation head page is missing",
                    )
                })?;
            validate_recall_index_entry_namespaces(&page, &["conversation_transcript"], &[])?;
            for entry in &page.entries {
                let record = context
                    .cached_json::<TranscriptTurnRecord>(&entry.namespace, &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "conversation transcript owner is missing",
                        )
                    })?;
                if &record.key != conversation_key
                    || record.subject != mounted_subject_id
                    || crate::store_internal::transcript_turn_storage_key(
                        &record.key,
                        mounted_subject_id,
                        &record.turn_id,
                    ) != entry.key
                {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "conversation transcript owner scope or address drift",
                    ));
                }
                if !scope.permits_turn(&record) {
                    continue;
                }
                let visible =
                    record.visible_session_message_count(TranscriptReplayView::ModelContext);
                visible_messages += visible;
                if visible > 0
                    && latest_visible_chat
                        .as_ref()
                        .is_none_or(|(sequence, _)| record.sequence > *sequence)
                {
                    latest_visible_chat = Some((record.sequence, record.session_chat_id.clone()));
                }
                let aux_root = ConversationTranscriptAuxManifest::build(
                    1,
                    memory_space_id,
                    mounted_subject_id,
                    channel_id,
                    conversation_id,
                    &record.turn_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let Some(aux) = context
                    .materialize_typed_index::<ConversationTranscriptAuxManifest>(&aux_root)?
                else {
                    continue;
                };
                validate_recall_index_entry_namespaces(
                    &aux,
                    &[
                        "conversation_transcript_attr",
                        "conversation_transcript_derived_ref",
                    ],
                    &[],
                )?;
                for entry in &aux.entries {
                    match entry.namespace.as_str() {
                        "conversation_transcript_attr" => {
                            let attr = context
                                .cached_json::<TranscriptAttrEnvelope>(
                                    &entry.namespace,
                                    &entry.key,
                                )?
                                .ok_or_else(|| {
                                    Error::config(
                                        "production_recall_materialize",
                                        "conversation transcript attr owner is missing",
                                    )
                                })?;
                            if &attr.target.key != conversation_key
                                || attr.target.turn_id != record.turn_id
                                || attr.validate_for_record(&record).is_err()
                            {
                                return Err(Error::config(
                                    "production_recall_materialize",
                                    "conversation transcript attr scope drift",
                                ));
                            }
                        }
                        "conversation_transcript_derived_ref" => {
                            let derived = context
                                .cached_json::<DerivedMemoryRef>(&entry.namespace, &entry.key)?
                                .ok_or_else(|| {
                                    Error::config(
                                        "production_recall_materialize",
                                        "conversation derived ref owner is missing",
                                    )
                                })?;
                            let derived_subject = derived
                                .subject_id
                                .as_deref()
                                .or(derived.source.subject_id.as_deref());
                            if derived.source.memory_space_id != memory_space_id
                                || derived.source.channel_id != channel_id
                                || derived.source.conversation_id != conversation_id
                                || derived.source.turn_id != record.turn_id
                                || derived_subject != Some(mounted_subject_id)
                                || derived
                                    .subject_id
                                    .as_deref()
                                    .zip(derived.source.subject_id.as_deref())
                                    .is_some_and(|(owner, source_owner)| owner != source_owner)
                            {
                                return Err(Error::config(
                                    "production_recall_materialize",
                                    "conversation derived ref scope drift",
                                ));
                            }
                        }
                        _ => unreachable!("namespace admission checked above"),
                    }
                }
            }
        }
    }

    Ok(latest_visible_chat.map(|(_, chat)| chat))
}
