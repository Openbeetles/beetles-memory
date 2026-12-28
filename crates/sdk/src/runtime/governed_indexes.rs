use super::*;
use crate::runtime::perception_store::{
    decode_episode_source_identity, perception_episode_storage_key, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
};
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[cfg_attr(feature = "target-esp", path = "governed_indexes/facet_plan_esp.rs")]
mod facet_plan;
pub(crate) use facet_plan::plan_governed_owner_facet_index_changes;

pub(crate) fn project_long_term_evidence(
    reader: &dyn RuntimeKnownJsonRead,
    entry: &LongTermMemoryEntry,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
) -> Result<LongTermMemoryEntry> {
    let mut available = BTreeSet::new();
    for source in &entry.transcript_sources {
        let Some(subject) = source.subject_id.as_deref() else {
            continue;
        };
        let key = ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let physical_key =
            bm_core::memory::TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
        let overlay = changed.iter().find(|(_, after)| {
            after.key == key && after.subject == subject && after.turn_id == source.turn_id
        });
        let is_available = match overlay {
            Some((_, after)) => {
                source.is_available_for_fact(after, entry.subject_visibility.private_scope())
            }
            None => reader
                .read_known_json_docs(
                    crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &[physical_key],
                )?
                .into_iter()
                .next()
                .map(|doc| {
                    bm_core::compact_runtime::json::from_value::<
                        bm_core::memory::TranscriptTurnHeader,
                    >(doc.value)
                })
                .transpose()
                .map_err(|error| Error::config("long_term_source_evidence", error.to_string()))?
                .is_some_and(|header| {
                    source.is_available_for_fact_header(
                        &header,
                        entry.subject_visibility.private_scope(),
                    )
                }),
        };
        if is_available {
            available.insert(source.display_citation());
        }
    }
    let projected =
        entry.project_transcript_evidence(|source| available.contains(&source.display_citation()));
    if projected.content.is_empty() {
        return Ok(projected);
    }
    for source in &entry.perception_sources {
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        if !reader
            .read_known_json_docs(
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .is_empty()
        {
            return Ok(projected.redact_perception_derived());
        }
        let episode_ref = reader
            .read_known_json_docs(PERCEPTION_EPISODE_NAMESPACE, std::slice::from_ref(&key))?
            .into_iter()
            .next()
            .map(|document| decode_episode_source_identity(&document.value).map(|(r, _, _)| r))
            .transpose()?;
        if episode_ref.as_ref() != Some(source) {
            return Ok(projected.redact_perception_derived());
        }
    }
    Ok(projected)
}
