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
                    serde_json::from_value(value.clone()).map_err(|error| {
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
                let manifest = bm_core::compact_runtime::json::from_value::<
                    ConversationRecallManifest,
                >(value.clone())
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
            "conversation_transcript" => {
                let record = bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("store_scoped_projection", format!("transcript: {error}"))
                })?;
                if namespaces.contains(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE) {
                    addresses.insert((
                        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE.to_string(),
                        ConversationTranscriptAuxManifest::build(
                            1,
                            &record.key.memory_space_id,
                            &record.subject,
                            &record.key.channel_id,
                            &record.key.conversation_id,
                            &record.turn_id,
                            std::iter::empty(),
                        )?
                        .physical_key,
                    ));
                }
                if namespaces.contains(crate::store_internal::message_index::NAMESPACE) {
                    for (locator, _, _) in message_locators(&record) {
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
