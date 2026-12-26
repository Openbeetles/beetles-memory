use super::*;
use crate::store_internal::transaction::StoreEngineMutation;
use crate::store_internal::unified_transcript::{
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use bm_core::memory::{
    project_settled_turn_record, SubjectSoulGenerationLayerKindV1, SubjectSoulSourceRefV1,
    TranscriptItemRecord, TranscriptTurnHeader, TranscriptTurnRecord,
};

pub(super) fn subject_soul_persona_item_addresses(
    json: &BTreeMap<(String, String), Value>,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    let persona_ns = SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence.canonical_namespace();
    for ((namespace, _), value) in json {
        if namespace != persona_ns {
            continue;
        }
        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
        for source in &document.source_lineage {
            if !matches!(source, SubjectSoulSourceRefV1::Transcript(_)) {
                continue;
            }
            let turn_addr = subject_soul_source_address(source)?;
            let Some(turn_val) = json.get(&turn_addr) else {
                continue;
            };
            let header: TranscriptTurnHeader = decode_value(turn_val)?;
            if header.turn_phase.is_settled()
                && header.item_count > 0
                && header.first_item_seq <= header.last_item_seq
            {
                for seq in header.first_item_seq..=header.last_item_seq {
                    let addr = (
                        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.into(),
                        TranscriptItemRecord::storage_key_for(
                            &header.key,
                            &header.mounted_subject_id,
                            seq,
                        ),
                    );
                    if !json.contains_key(&addr) {
                        addresses.insert(addr);
                    }
                }
            }
        }
    }
    Ok(addresses.into_iter().collect())
}

/// Streams missing transcript item addresses required by post-image
/// `TurnPersonaEvidence` documents directly into `emit` without cloning JSON
/// documents or collecting unbounded sequence ranges into memory.
pub(crate) fn emit_subject_soul_persona_item_addresses_for_tx(
    touched_json: &BTreeMap<(String, String), Value>,
    mutations: &[StoreEngineMutation],
    mut emit: impl FnMut((String, String)) -> Result<()>,
) -> Result<()> {
    let persona_ns = SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence.canonical_namespace();
    let mut persona_docs: BTreeMap<&str, &Value> = BTreeMap::new();
    let mut turn_headers: BTreeMap<&str, &Value> = BTreeMap::new();
    for ((namespace, key), value) in touched_json {
        if namespace == persona_ns {
            persona_docs.insert(key.as_str(), value);
        } else if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            turn_headers.insert(key.as_str(), value);
        }
    }
    for mutation in mutations {
        match mutation {
            StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } => {
                if namespace == persona_ns {
                    persona_docs.insert(key.as_str(), value);
                } else if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                    turn_headers.insert(key.as_str(), value);
                }
            }
            StoreEngineMutation::DeleteJson { namespace, key }
            | StoreEngineMutation::DeleteJsonIfPresent { namespace, key, .. } => {
                if namespace == persona_ns {
                    persona_docs.remove(key.as_str());
                } else if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                    turn_headers.remove(key.as_str());
                }
            }
            StoreEngineMutation::PutBlob { .. }
            | StoreEngineMutation::DeleteBlob { .. }
            | StoreEngineMutation::DeleteBlobIfPresent { .. }
            | StoreEngineMutation::AppendEvent { .. } => {}
        }
    }
    if persona_docs.is_empty() {
        return Ok(());
    }
    let mut seen_turn_keys: BTreeSet<&str> = BTreeSet::new();
    for value in persona_docs.values() {
        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
        for source in &document.source_lineage {
            if !matches!(source, SubjectSoulSourceRefV1::Transcript(_)) {
                continue;
            }
            let (source_ns, source_key) = subject_soul_source_address(source)?;
            if source_ns != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                continue;
            }
            let Some((&turn_key, &turn_val)) = turn_headers.get_key_value(source_key.as_str())
            else {
                continue;
            };
            if !seen_turn_keys.insert(turn_key) {
                continue;
            }
            let header: TranscriptTurnHeader = decode_value(turn_val)?;
            if header.turn_phase.is_settled()
                && header.item_count > 0
                && header.first_item_seq <= header.last_item_seq
            {
                for seq in header.first_item_seq..=header.last_item_seq {
                    emit((
                        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.into(),
                        TranscriptItemRecord::storage_key_for(
                            &header.key,
                            &header.mounted_subject_id,
                            seq,
                        ),
                    ))?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn project_turn_from_json_map(
    json: &BTreeMap<(String, String), Value>,
    header: &TranscriptTurnHeader,
) -> Result<TranscriptTurnRecord> {
    let mut items = Vec::new();
    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
        for seq in header.first_item_seq..=header.last_item_seq {
            let key =
                TranscriptItemRecord::storage_key_for(&header.key, &header.mounted_subject_id, seq);
            if let Some(val) = json.get(&(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(), key))
            {
                let item: TranscriptItemRecord = decode_value(val)?;
                if item.turn_id == header.turn_id {
                    items.push(item);
                }
            }
        }
    }
    project_settled_turn_record(header, &items, |_| Ok(None))
        .map_err(|error| closure_error(error.to_string()))
}
