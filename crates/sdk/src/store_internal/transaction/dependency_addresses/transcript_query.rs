use super::*;

pub(in crate::store_internal::transaction) fn scoped_transcript_query_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
    scope: &crate::StoreScopedProjectionScope,
    max_entries: usize,
) -> Result<Vec<(String, String)>> {
    let Some(mounted_subject_id) = scope.mounted_subject_id() else {
        return Ok(Vec::new());
    };
    let mut addresses = BTreeSet::new();
    for ((namespace, _), value) in scoped_json {
        match namespace.as_str() {
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE => {
                let head: bm_core::memory::ConversationCatalogHead =
                    bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
                        Error::config("store_scoped_projection", error.to_string())
                    })?;
                head.validate()?;
                if head.key.memory_space_id != scope.memory_space_id
                    || head.mounted_subject_id != mounted_subject_id
                {
                    return Err(Error::config(
                        "store_scoped_projection",
                        "catalog head outside requested scope",
                    ));
                }
                if namespaces.contains(TRANSCRIPT_CATALOG_STATE_NAMESPACE) {
                    for channel in [None, Some(head.key.channel_id.as_str())] {
                        addresses.insert((
                            TRANSCRIPT_CATALOG_STATE_NAMESPACE.to_owned(),
                            catalog_state_key(
                                &head.key.memory_space_id,
                                mounted_subject_id,
                                channel,
                            ),
                        ));
                    }
                }
                if namespaces.contains(CONVERSATION_RECALL_MANIFEST_NAMESPACE) {
                    addresses.insert((
                        CONVERSATION_RECALL_MANIFEST_NAMESPACE.to_owned(),
                        ConversationRecallManifest::build(
                            1,
                            &head.key.memory_space_id,
                            mounted_subject_id,
                            &head.key.channel_id,
                            &head.key.conversation_id,
                            0,
                            0,
                        )?
                        .physical_key,
                    ));
                }
            }
            CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                let manifest = bm_core::compact_runtime::json::from_value_ref::<
                    ConversationRecallManifest,
                >(&value)
                .map_err(|error| {
                    Error::config(
                        "store_scoped_projection",
                        format!("conversation head: {error}"),
                    )
                })?;
                if namespaces.contains(CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE) {
                    if manifest.page_count > max_entries as u64 {
                        return Err(Error::config_code(
                            "store_scoped_projection_budget_exceeded",
                            "scoped_pages_exceed_operation_budget",
                        ));
                    }
                    for page_id in 0..manifest.page_count {
                        addresses.insert((
                            CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE.to_string(),
                            ConversationTranscriptPageIndex::build(
                                1,
                                &manifest.memory_space_id,
                                &manifest.mounted_subject_id,
                                &manifest.channel_id,
                                &manifest.conversation_id,
                                &format!("{page_id:020}"),
                                std::iter::empty(),
                            )?
                            .physical_key,
                        ));
                    }
                }
            }
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
                let header = bm_core::compact_runtime::json::from_value_ref::<
                    bm_core::memory::TranscriptTurnHeader,
                >(&value)
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("transcript: {error}"))
                })?;
                if header.turn_phase.is_open() {
                    continue;
                }
                if namespaces.contains(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE) {
                    addresses.insert((
                        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE.to_string(),
                        ConversationTranscriptAuxManifest::build(
                            1,
                            &header.key.memory_space_id,
                            &header.mounted_subject_id,
                            &header.key.channel_id,
                            &header.key.conversation_id,
                            &header.turn_id,
                            std::iter::empty(),
                        )?
                        .physical_key,
                    ));
                }
                if namespaces.contains(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                ) && header.item_count > 0
                {
                    for seq in header.first_item_seq..=header.last_item_seq {
                        addresses.insert((
                            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                                .to_string(),
                            bm_core::memory::TranscriptItemRecord::storage_key_for(
                                &header.key,
                                &header.mounted_subject_id,
                                seq,
                            ),
                        ));
                    }
                }
                if namespaces.contains(crate::store_internal::message_index::NAMESPACE) {
                    for locator in
                        crate::store_internal::transcript_query::message_locators_from_header(
                            &header,
                        )
                    {
                        addresses.insert((
                            crate::store_internal::message_index::NAMESPACE.to_owned(),
                            search_message_manifest_key(&locator),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(addresses.into_iter().collect())
}
