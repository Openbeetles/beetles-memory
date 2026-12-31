//! Compact private growth records. The ESP pulse consumes one canonical turn.
//! Bind each independently replaced field, including the first narrative that
//! can outlive later continuity bridges. No transcript body is copied here.
use super::{
    long_term_skill_ops::FactPartition,
    soul_ops::{bare_hex_sha256, NS_PG_DOC, NS_SOUL_INWARD, NS_SOUL_REL},
    store::{CompactEspStore, CompactMutation},
    MemoryRuntime,
};
use bm_core::{
    memory::{
        normalize_private_garden_doc_path, ConversationKey, PrivateGardenDoc,
        SubjectInwardRecordV1, SubjectRelationshipOverlayV1, TranscriptEvidenceRef,
        TranscriptTurnRecord, PRIVATE_GARDEN_MAX_DOC_BYTES,
    },
    Error, Result,
};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inward {
    pub state: SubjectInwardRecordV1,
    pub mood: Option<Box<TranscriptEvidenceRef>>,
    pub narrative: Option<Box<TranscriptEvidenceRef>>,
    pub bridge: Option<Box<TranscriptEvidenceRef>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sourced<T> {
    source: TranscriptEvidenceRef,
    value: T,
}

pub(super) fn soul_subject_prefix(space: &str, subject: &str) -> String {
    format!(
        "s:{}:",
        &bare_hex_sha256(
            "compact_esp_soul_subject_v37",
            &[space.as_bytes(), subject.as_bytes()]
        )[..16]
    )
}

fn partition_soul_prefix(partition: &FactPartition) -> String {
    let mounted = partition.scope().mounted();
    soul_subject_prefix(&mounted.space_id, &mounted.subject_id)
}

pub(super) fn inward_key(partition: &FactPartition) -> String {
    format!(
        "{}si:{}",
        partition_soul_prefix(partition),
        &partition.digest()[..22]
    )
}

pub(super) fn rel_key(partition: &FactPartition, relationship: &str) -> String {
    format!(
        "{}sr:{}",
        partition_soul_prefix(partition),
        &bare_hex_sha256(
            "compact_soul_relationship_v37",
            &[partition.digest().as_bytes(), relationship.as_bytes()]
        )[..22]
    )
}

pub(super) fn private_garden_key(partition: &FactPartition, soul_id: &str, path: &str) -> String {
    format!(
        "{}pg:{}",
        partition_soul_prefix(partition),
        &bare_hex_sha256(
            "compact_garden_source_v37",
            &[
                partition.digest().as_bytes(),
                soul_id.as_bytes(),
                path.as_bytes()
            ]
        )[..22]
    )
}

impl MemoryRuntime {
    pub(super) fn soul_turn_current(&self, turn: &TranscriptTurnRecord) -> Result<bool> {
        let Some(admission) = turn
            .learning_evidence
            .as_ref()
            .and_then(|e| e.selection_receipt.as_ref())
            .and_then(|r| r.soul_source_admission.as_ref())
        else {
            return Ok(false);
        };
        Ok(self
            .current_soul_turn_source_admission()?
            .is_some_and(|current| admission.permits_current(&current)))
    }

    fn soul_field_live(
        &self,
        partition: &FactPartition,
        source: Option<&TranscriptEvidenceRef>,
    ) -> Result<bool> {
        let Some(source) = source else {
            return Ok(false);
        };
        let key = ConversationKey::new(
            &source.memory_space_id,
            &source.channel_id,
            &source.conversation_id,
        )?;
        let head = self.read_learning_head(&key)?;
        let Some(turn) = self.governed_turn(&head, &source.turn_id)? else {
            return Ok(false);
        };
        Ok(source.is_available_for_fact(&turn, Some(partition.scope()))
            && self.soul_turn_current(&turn)?)
    }

    pub(super) fn load_soul_inward(&self) -> Result<Box<SubjectInwardRecordV1>> {
        Ok(Box::new(
            self.load_inward_for(&self.config.fact_partition)?.state,
        ))
    }

    pub(super) fn load_inward_for(&self, partition: &FactPartition) -> Result<Box<Inward>> {
        let mut current = self
            .config
            .store
            .get_json_boxed::<Inward>(NS_SOUL_INWARD, &inward_key(partition))?
            .unwrap_or_default();
        // A single pulse often supplies every field. Resolve each distinct
        // turn once, before dropping any of its field references.
        let mood = self.soul_field_live(partition, current.mood.as_deref())?;
        let narrative = if current.narrative == current.mood {
            mood
        } else {
            self.soul_field_live(partition, current.narrative.as_deref())?
        };
        let bridge = if current.bridge == current.mood {
            mood
        } else if current.bridge == current.narrative {
            narrative
        } else {
            self.soul_field_live(partition, current.bridge.as_deref())?
        };
        if !mood {
            current.state.inner_life = None;
            current.mood = None;
        }
        if !narrative {
            current.state.self_model = None;
            current.narrative = None;
        }
        if let Some(sc) = current.state.self_continuity.as_mut() {
            if !bridge {
                sc.continuity_bridge.clear();
                current.bridge = None;
            }
        }
        Ok(current)
    }

    pub(super) fn load_soul_rel(&self) -> Result<Box<SubjectRelationshipOverlayV1>> {
        let id = bm_core::memory::resolve_relationship_id(
            &self.config.subject_id,
            self.active_continuity_relationship_id(),
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        )?;
        let p = &self.config.fact_partition;
        let row = self
            .config
            .store
            .get_json_boxed::<Sourced<Box<SubjectRelationshipOverlayV1>>>(
                NS_SOUL_REL,
                &rel_key(p, &id),
            )?;
        if let Some(row) = row {
            if self.soul_field_live(p, Some(&row.source))? {
                return Ok(row.value);
            }
        }
        Ok(Box::default())
    }

    pub(super) fn voice_record(
        partition: &FactPartition,
        id: &str,
        turn: &TranscriptTurnRecord,
        overlay: &SubjectRelationshipOverlayV1,
    ) -> Result<CompactMutation> {
        CompactEspStore::put_json_serialized(
            NS_SOUL_REL,
            &rel_key(partition, id),
            &Sourced {
                source: TranscriptEvidenceRef::from_turn(turn),
                value: overlay,
            },
        )
    }

    pub(super) fn upsert_private_garden_record(
        &self,
        turn: &TranscriptTurnRecord,
        path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<CompactMutation> {
        let path = normalize_private_garden_doc_path(path)?;
        if content.len() > PRIVATE_GARDEN_MAX_DOC_BYTES {
            return Err(Error::config_code(
                "private_garden",
                "doc_exceeds_byte_budget",
            ));
        }
        let partition = FactPartition::new(turn.require_source_scope()?.clone())?;
        // The governed pulse checked this exact turn admission before
        // planning. Retain its owner rather than resolving a new live Soul.
        let owner = &turn
            .learning_evidence
            .as_ref()
            .and_then(|e| e.selection_receipt.as_ref())
            .and_then(|r| r.soul_source_admission.as_ref())
            .ok_or_else(|| Error::config_code("private_garden", "missing_soul_owner"))?
            .owner;
        let key = private_garden_key(&partition, &owner.soul_id, &path);
        let prior = self
            .config
            .store
            .get_json_boxed::<Sourced<PrivateGardenDoc>>(NS_PG_DOC, &key)?;
        let revision = match prior {
            Some(old) if old.value.path != path => {
                return Err(Error::config_code("private_garden", "address_mismatch"))
            }
            Some(old) if self.soul_field_live(&partition, Some(&old.source))? => {
                old.value.revision.saturating_add(1)
            }
            _ => 1,
        };
        let doc = PrivateGardenDoc {
            path,
            content: content.to_owned(),
            updated_at: now_secs,
            revision,
        };
        CompactEspStore::put_json_serialized(
            NS_PG_DOC,
            &key,
            &Sourced {
                source: TranscriptEvidenceRef::from_turn(turn),
                value: doc,
            },
        )
    }
}
