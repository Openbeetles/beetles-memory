//! Typed single-document scope ownership matching for archive export, import, and orphan pruning.

use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, scoped_memory_facet_owner_storage_key,
    ConversationCatalogHead, ConversationKey, DerivedMemoryRef, GovernedMemoryOwnerPlane,
    LongTermMemoryHeadManifest, LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest,
    MemoryFacetIndexDoc, PerceptionSourceDependentsRootV1, TranscriptAttrEnvelope,
    LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use serde_json::Value;

use crate::ops::MemoryArchiveScope;
use crate::runtime::perception_store::{
    perception_episode_storage_key, PerceptionEpisodeEvidenceV1,
    PerceptionHistoricalAuthorizationV1, PerceptionSourceEpisodeCountV1, PerceptionTurnTaintV1,
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::recall_store::index::{
    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};
use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE, RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::transcript_store::catalog_state::TranscriptCatalogState;
use crate::runtime::transcript_store::cursor::TranscriptQueryKeyringV1;
use crate::runtime::transcript_store::keys::{
    catalog_state_key, exact_derived_owner_subject, keyring_key, transcript_attr_storage_key,
    transcript_derived_ref_storage_key,
};
use crate::runtime::transcript_store::message_index::MessageIndexRow;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
    CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::transcript_index::catalog_head_key;

/// Checks whether an archive-eligible `(namespace, key, value)` belongs to `scope`.
pub(crate) fn json_document_belongs_to_scope(
    namespace: &str,
    key: &str,
    value: &Value,
    scope: &MemoryArchiveScope,
) -> bool {
    let space = scope.memory_space_id();
    let Some(subject) = scope.mounted_subject_id() else {
        // SharedProgram owns only protected local RuntimeSkill records (zero archive-eligible docs).
        return false;
    };
    let lt_owner = space;
    match namespace {
        LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>(value)
                .is_ok_and(|m| {
                    m.memory_space_id == space
                        && m.factual_owner_id == lt_owner
                        && long_term_version_material_key(
                            &m.memory_space_id,
                            &m.factual_owner_id,
                            &m.owner_ref,
                            m.owner_revision,
                        )
                        .is_ok_and(|e| e == key)
                })
        }
        LONG_TERM_HEAD_MANIFEST_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            LongTermMemoryHeadManifest,
        >(value)
        .is_ok_and(|h| {
            h.memory_space_id == space
                && h.factual_owner_id == lt_owner
                && long_term_version_head_key(&h.memory_space_id, &h.factual_owner_id, &h.owner_ref)
                    .is_ok_and(|e| e == key)
        }),
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionScopeManifest>(
                value,
            )
            .is_ok_and(|m| {
                m.memory_space_id == space
                    && m.factual_owner_id == lt_owner
                    && m.physical_key == key
                    && long_term_version_scope_manifest_key(&m.memory_space_id, &m.factual_owner_id)
                        .is_ok_and(|e| e == key)
            })
        }
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
            value.get("memory_space_id").and_then(Value::as_str) == Some(space)
                && value.get("mounted_subject_id").and_then(Value::as_str) == Some(lt_owner)
                && control_plane_scope_manifest_key(space, lt_owner).is_ok_and(|e| e == key)
        }
        CONVERSATION_META_NAMESPACE
        | CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        | CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE => {
            value
                .get("key")
                .and_then(|k| k.get("memory_space_id"))
                .and_then(Value::as_str)
                == Some(space)
                && value.get("mounted_subject_id").and_then(Value::as_str) == Some(subject)
        }
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<ConversationCatalogHead>(value)
                .is_ok_and(|h| {
                    h.validate().is_ok()
                        && h.key.memory_space_id == space
                        && h.mounted_subject_id == subject
                        && catalog_head_key(&h.key, subject) == key
                })
        }
        TRANSCRIPT_CATALOG_STATE_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<TranscriptCatalogState>(value)
                .is_ok_and(|r| {
                    r.memory_space_id == space
                        && r.mounted_subject_id == subject
                        && catalog_state_key(
                            &r.memory_space_id,
                            &r.mounted_subject_id,
                            r.channel_id.as_deref(),
                        ) == key
                })
        }
        MESSAGE_INDEX_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<MessageIndexRow>(value).is_ok_and(
                |row| {
                    row.locator.key.memory_space_id == space
                        && row.locator.mounted_subject_id == subject
                        && row.validate(key).is_ok()
                },
            )
        }
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            TranscriptQueryKeyringV1,
        >(value)
        .is_ok_and(|kr| {
            kr.validate_for_memory_space(space).is_ok() && keyring_key(&kr.memory_space_id) == key
        }),
        "continuity_capsule"
        | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
        | ARCHIVE_RECALL_ADDRESS_NAMESPACE
        | CONVERSATION_RECALL_MANIFEST_NAMESPACE
        | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
        | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
        | MEMORY_GRAPH_NODE_NAMESPACE
        | MEMORY_GRAPH_EDGE_NAMESPACE
        | MEMORY_GRAPH_BACKLINK_NAMESPACE
        | MEMORY_GRAPH_INDEX_NAMESPACE
        | MEMORY_GRAPH_REVISION_NAMESPACE
        | MEMORY_GRAPH_MANIFEST_NAMESPACE
        | MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
        | MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
        | MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
        | GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
        | GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
        | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE => {
            value.get("memory_space_id").and_then(Value::as_str) == Some(space)
                && value.get("mounted_subject_id").and_then(Value::as_str) == Some(subject)
        }
        CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<TranscriptAttrEnvelope>(value)
                .is_ok_and(|attr| {
                    attr.target.key.memory_space_id == space
                        && transcript_attr_storage_key(&attr.target.key, subject, &attr) == key
                })
        }
        CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<DerivedMemoryRef>(value).is_ok_and(
                |derived| {
                    derived.source.memory_space_id == space
                        && exact_derived_owner_subject(&derived).ok() == Some(subject)
                        && ConversationKey::new(
                            &derived.source.memory_space_id,
                            &derived.source.channel_id,
                            &derived.source.conversation_id,
                        )
                        .and_then(|conv_key| {
                            transcript_derived_ref_storage_key(&conv_key, subject, &derived)
                        })
                        .is_ok_and(|expected| expected == key)
                },
            )
        }
        MEMORY_FACET_INDEX_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            MemoryFacetIndexDoc,
        >(value)
        .is_ok_and(|f| {
            let lane = match f.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => lt_owner,
                GovernedMemoryOwnerPlane::EvidenceDocument => subject,
                _ => return false,
            };
            f.memory_space_id == space
                && f.subject_ids.iter().any(|s| s == lane)
                && scoped_memory_facet_owner_storage_key(space, lane, &f.owner_ref)
                    .is_ok_and(|e| e == key)
        }),
        MEMORY_FACET_POSTING_NAMESPACE => {
            value.get("memory_space_id").and_then(Value::as_str) == Some(space)
                && matches!(
                    value.get("subject_id").and_then(Value::as_str),
                    Some(s) if s == subject || s == lt_owner
                )
        }
        PERCEPTION_EPISODE_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<PerceptionEpisodeEvidenceV1>(value)
                .is_ok_and(|ep| {
                    ep.memory_space_id == space
                        && ep.subject_id == subject
                        && ep.key().is_ok_and(|e| e == key)
                })
        }
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            PerceptionSourceDependentsRootV1,
        >(value)
        .is_ok_and(|root| {
            root.source.memory_space_id == space
                && root.source.subject_id == subject
                && perception_episode_storage_key(
                    &root.source.memory_space_id,
                    &root.source.subject_id,
                    &root.source.source,
                    &root.source.episode_id,
                )
                .is_ok_and(|e| e == key)
                && root.validate_contract().is_ok()
        }),
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<PerceptionHistoricalAuthorizationV1>(
                value,
            )
            .is_ok_and(|h| {
                h.source.memory_space_id == space
                    && h.source.subject_id == subject
                    && h.key().is_ok_and(|e| e == key)
                    && h.validate_contract().is_ok()
            })
        }
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
            bm_core::compact_runtime::json::from_value_ref::<PerceptionSourceEpisodeCountV1>(value)
                .is_ok_and(|c| {
                    c.memory_space_id == space
                        && c.subject_id == subject
                        && c.key().is_ok_and(|e| e == key)
                })
        }
        PERCEPTION_TURN_TAINT_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            PerceptionTurnTaintV1,
        >(value)
        .is_ok_and(|t| {
            t.memory_space_id == space && t.subject_id == subject && t.key().is_ok_and(|e| e == key)
        }),
        MEMORY_MUTATION_RECEIPT_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            bm_core::memory::MemoryMutationReceipt,
        >(value)
        .is_ok_and(|r| {
            r.validate_contract().is_ok()
                && r.identity.memory_space_id() == space
                && r.identity.mounted_subject_id() == subject
        }),
        RECALL_OWNER_SCOPE_BINDING_NAMESPACE
        | LONG_TERM_CONTROL_REVISION_NAMESPACE
        | LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE
        | LONG_TERM_CONTROL_AUDIT_NAMESPACE
        | LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
        | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
        | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
        | "task_run"
        | "task_learning" => super::disclosure::control_or_task_doc_belongs_to_scope(
            namespace, key, value, space, subject, lt_owner,
        ),
        _ => false,
    }
}
