//! Clean single-source scope ownership & dependency expansion over `MemoryStorage` and `StoreSnapshot`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key,
    long_term_version_scope_manifest_key, memory_facet_manifest_key,
    memory_graph_scope_manifest_key, scoped_memory_facet_owner_storage_key,
    ConversationCatalogHead, GovernedMemoryOwnerPlane, LongTermMemoryHeadManifest,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryFacetIndexDoc,
    MemoryFacetIndexManifest, MemoryGraphBacklinkMembership, MemoryGraphEdgeMembership,
    MemoryGraphNodeMembership, MemoryGraphScopeManifest, PerceptionSourceDependentsRootV1,
    TranscriptItemRecord, TranscriptTurnHeader, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE, MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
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
    decode_typed_recall_index, ActiveTaskRunByChatIndex, ContinuityCapsuleScopeIndex,
    ConversationRecallManifest, ConversationTranscriptAuxManifest, ConversationTranscriptPageIndex,
    RecallIndexAddressKind, TaskLearningByChatIndex, TypedRecallIndex,
    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE, ARCHIVE_RECALL_ADDRESS_NAMESPACE,
    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE, CONVERSATION_RECALL_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
};
use crate::runtime::recall_store::index_archive::ArchiveRecallAddress;
use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, governed_evidence_source_claim_manifest_key,
    recall_owner_scope_binding_key, ControlPlaneScopeManifest, GovernedEvidenceSourceClaimManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
    RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::transcript_store::catalog_state::{
    message_locators_from_header, TranscriptCatalogState,
};
use crate::runtime::transcript_store::cursor::TranscriptQueryKeyringV1;
use crate::runtime::transcript_store::keys::{catalog_state_key, keyring_key};
use crate::runtime::transcript_store::message_index::MessageIndexRow;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::{
    archive_json_namespaces, lookup_json_namespace, CONVERSATION_META_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    MESSAGE_INDEX_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::transcript_index::{catalog_head_key, search_message_manifest_key};
use crate::storage::types::StoreSnapshot;

pub(crate) const SCOPE_STAGE: &str = "store_scoped_projection";

pub(crate) fn is_memory_graph_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        MEMORY_GRAPH_NODE_NAMESPACE
            | MEMORY_GRAPH_EDGE_NAMESPACE
            | MEMORY_GRAPH_BACKLINK_NAMESPACE
            | MEMORY_GRAPH_INDEX_NAMESPACE
            | MEMORY_GRAPH_REVISION_NAMESPACE
            | MEMORY_GRAPH_MANIFEST_NAMESPACE
            | MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE
            | MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE
            | MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE
    )
}

pub(crate) fn is_recall_manifest_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        CONVERSATION_RECALL_MANIFEST_NAMESPACE
            | CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE
            | CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE
            | ARCHIVE_RECALL_ADDRESS_NAMESPACE
            | CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE
            | ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE
            | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
    )
}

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
        "conversation_transcript_attr" | "conversation_transcript_derived_ref" => {
            value.get("memory_space_id").and_then(Value::as_str) == Some(space)
                && (value.get("mounted_subject_id").and_then(Value::as_str) == Some(subject)
                    || value.get("subject_id").and_then(Value::as_str) == Some(subject))
        }
        MEMORY_FACET_INDEX_NAMESPACE => bm_core::compact_runtime::json::from_value_ref::<
            MemoryFacetIndexDoc,
        >(value)
        .is_ok_and(|facet| {
            let owner_scope_id = match facet.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => lt_owner,
                GovernedMemoryOwnerPlane::EvidenceDocument => subject,
                _ => return false,
            };
            facet.memory_space_id == space
                && facet.subject_ids.iter().any(|s| s == owner_scope_id)
                && scoped_memory_facet_owner_storage_key(
                    &facet.memory_space_id,
                    owner_scope_id,
                    &facet.owner_ref,
                )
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

fn root_addresses_for_scope(scope: &MemoryArchiveScope) -> Result<Vec<(String, String)>> {
    let Some(subject) = scope.mounted_subject_id() else {
        return Ok(Vec::new());
    };
    let space = scope.memory_space_id();
    let mut out = vec![
        (
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            long_term_version_scope_manifest_key(space, space)?,
        ),
        (
            MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            memory_facet_manifest_key(space, space)
                .map_err(|e| Error::config(SCOPE_STAGE, format!("{e:?}")))?,
        ),
        (
            MEMORY_FACET_POSTING_NAMESPACE.to_string(),
            memory_facet_manifest_key(space, subject)
                .map_err(|e| Error::config(SCOPE_STAGE, format!("{e:?}")))?,
        ),
        (
            MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
            memory_graph_scope_manifest_key(space, subject),
        ),
        (
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            governed_evidence_source_claim_manifest_key(space, subject)?,
        ),
        (
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            control_plane_scope_manifest_key(space, space)?,
        ),
        (
            TRANSCRIPT_CATALOG_STATE_NAMESPACE.to_string(),
            catalog_state_key(space, subject, None),
        ),
        (
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
            keyring_key(space),
        ),
    ];
    out.sort();
    out.dedup();
    Ok(out)
}

pub(super) fn expand_one_doc_dependencies(
    namespace: &str,
    key: &str,
    value: &Value,
    scope: &MemoryArchiveScope,
    max_entries: usize,
    out: &mut BTreeSet<(String, String)>,
) -> Result<()> {
    let Some(subject) = scope.mounted_subject_id() else {
        return Ok(());
    };
    let space = scope.memory_space_id();
    match namespace {
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE => {
            let m: LongTermMemoryVersionScopeManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for b in m.head_bindings {
                out.insert((
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                    b.head_physical_key,
                ));
            }
            for b in m.transition_bindings {
                out.insert((
                    bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                    b.control_revision_physical_key,
                ));
            }
        }
        LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
            let h: LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            if h.terminal_transition_ref.is_none() {
                let fk = scoped_memory_facet_owner_storage_key(
                    &h.memory_space_id,
                    &h.factual_owner_id,
                    &h.owner_ref,
                )
                .map_err(|e| Error::config(SCOPE_STAGE, format!("{e:?}")))?;
                out.insert((MEMORY_FACET_INDEX_NAMESPACE.to_string(), fk));
            }
            for ret in h.retained_revision_digests {
                out.insert((
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        &h.memory_space_id,
                        &h.factual_owner_id,
                        &h.owner_ref,
                        ret.owner_revision,
                    )?,
                ));
            }
        }
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
            let m: ControlPlaneScopeManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for e in m.entries {
                out.insert((e.namespace, e.key));
            }
        }
        MEMORY_FACET_POSTING_NAMESPACE if value.get("posting_revisions").is_some() => {
            let m: MemoryFacetIndexManifest = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for p in m.posting_revisions {
                out.insert((MEMORY_FACET_POSTING_NAMESPACE.to_string(), p.posting_key));
            }
            for ov in m.owner_versions {
                let lane = match ov.owner_ref.owner_plane {
                    GovernedMemoryOwnerPlane::LongTerm => space,
                    GovernedMemoryOwnerPlane::EvidenceDocument => subject,
                    _ => continue,
                };
                if let Ok(fk) = scoped_memory_facet_owner_storage_key(space, lane, &ov.owner_ref) {
                    out.insert((MEMORY_FACET_INDEX_NAMESPACE.to_string(), fk));
                }
            }
        }
        MEMORY_GRAPH_MANIFEST_NAMESPACE => {
            let m: MemoryGraphScopeManifest = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for (ns, deps) in [
                (MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, m.node_memberships),
                (MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, m.edge_memberships),
                (
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                    m.backlink_memberships,
                ),
                (MEMORY_GRAPH_INDEX_NAMESPACE, m.recall_indexes),
            ] {
                for d in deps {
                    out.insert((ns.to_string(), d.storage_key));
                }
            }
            out.insert((
                MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
                m.revision.storage_key,
            ));
        }
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE => {
            let m: MemoryGraphNodeMembership =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            out.insert((MEMORY_GRAPH_NODE_NAMESPACE.to_string(), m.document_key));
        }
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE => {
            let m: MemoryGraphEdgeMembership =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            out.insert((MEMORY_GRAPH_EDGE_NAMESPACE.to_string(), m.document_key));
        }
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE => {
            let m: MemoryGraphBacklinkMembership =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            out.insert((MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(), m.document_key));
        }
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE => {
            let m: GovernedEvidenceSourceClaimManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for k in m.owner_keys {
                out.insert((GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), k));
            }
            for k in m.claim_keys {
                out.insert((GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(), k));
            }
        }
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE => {
            let h: ConversationCatalogHead = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            for ch in [None, Some(h.key.channel_id.as_str())] {
                out.insert((
                    TRANSCRIPT_CATALOG_STATE_NAMESPACE.to_string(),
                    catalog_state_key(&h.key.memory_space_id, subject, ch),
                ));
            }
            out.insert((
                CONVERSATION_RECALL_MANIFEST_NAMESPACE.to_string(),
                ConversationRecallManifest::build(
                    1,
                    &h.key.memory_space_id,
                    subject,
                    &h.key.channel_id,
                    &h.key.conversation_id,
                    0,
                    0,
                )?
                .physical_key,
            ));
        }
        CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
            let m: ConversationRecallManifest =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            if m.page_count > max_entries as u64 {
                return Err(Error::config_code(
                    "store_scoped_projection_budget_exceeded",
                    "scoped_pages_exceed_operation_budget",
                ));
            }
            for page_id in 0..m.page_count {
                out.insert((
                    CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE.to_string(),
                    ConversationTranscriptPageIndex::build(
                        1,
                        &m.memory_space_id,
                        &m.mounted_subject_id,
                        &m.channel_id,
                        &m.conversation_id,
                        &format!("{page_id:020}"),
                        std::iter::empty(),
                    )?
                    .physical_key,
                ));
            }
        }
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let h: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(value)
                .map_err(|e| Error::config(SCOPE_STAGE, e.to_string()))?;
            if h.turn_phase.is_open() {
                return Ok(());
            }
            out.insert((
                CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE.to_string(),
                ConversationTranscriptAuxManifest::build(
                    1,
                    &h.key.memory_space_id,
                    &h.mounted_subject_id,
                    &h.key.channel_id,
                    &h.key.conversation_id,
                    &h.turn_id,
                    std::iter::empty(),
                )?
                .physical_key,
            ));
            if h.item_count > 0 {
                for seq in h.first_item_seq..=h.last_item_seq {
                    out.insert((
                        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        TranscriptItemRecord::storage_key_for(&h.key, &h.mounted_subject_id, seq),
                    ));
                }
            }
            for loc in message_locators_from_header(&h) {
                out.insert((
                    MESSAGE_INDEX_NAMESPACE.to_string(),
                    search_message_manifest_key(&loc),
                ));
            }
        }
        _ if is_recall_manifest_namespace(namespace) => {
            let pfx = matches!(
                namespace,
                ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE | TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE
            )
            .then(|| {
                use crate::runtime::transcript_store::keys::encode_labeled;
                format!(
                    "{}__{}__{}",
                    encode_labeled("ms", space),
                    encode_labeled("subject", subject),
                    if namespace == ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE {
                        "run"
                    } else {
                        "learning"
                    }
                )
            });
            for entry in decode_manifest_entries(namespace, key, value)? {
                if pfx.as_deref().is_some_and(|p| !entry.key.starts_with(p)) {
                    continue;
                }
                let kind = match entry.kind {
                    RecallIndexAddressKind::Json => "json",
                    RecallIndexAddressKind::Blob => "blob",
                };
                out.insert((entry.namespace.clone(), entry.key.clone()));
                out.insert((
                    RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    recall_owner_scope_binding_key(kind, &entry.namespace, &entry.key)?,
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn decode_manifest_entries(
    namespace: &str,
    key: &str,
    value: &Value,
) -> Result<Vec<crate::runtime::recall_store::index::RecallIndexAddress>> {
    let v = value.clone();
    Ok(match namespace {
        CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
            decode_typed_recall_index::<ConversationRecallManifest>(key, v)?
                .entries()
                .to_vec()
        }
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
            decode_typed_recall_index::<ConversationTranscriptPageIndex>(key, v)?.entries
        }
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
            decode_typed_recall_index::<ConversationTranscriptAuxManifest>(key, v)?.entries
        }
        ARCHIVE_RECALL_ADDRESS_NAMESPACE => {
            decode_typed_recall_index::<ArchiveRecallAddress>(key, v)?.entries
        }
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
            decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(key, v)?.entries
        }
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
            decode_typed_recall_index::<ActiveTaskRunByChatIndex>(key, v)?.entries
        }
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
            decode_typed_recall_index::<TaskLearningByChatIndex>(key, v)?.entries
        }
        _ => Vec::new(),
    })
}

pub(crate) fn collect_scoped_json_addresses_in_map(
    json: &BTreeMap<(String, String), Value>,
    scope: &MemoryArchiveScope,
    capacity: StoreCapacityBudget,
) -> Result<BTreeSet<(String, String)>> {
    let mut scoped = BTreeMap::new();
    let eligible: BTreeSet<&str> = archive_json_namespaces().collect();
    for ((ns, key), val) in json {
        if !eligible.contains(ns.as_str()) {
            continue;
        }
        if json_document_belongs_to_scope(ns, key, val, scope) {
            scoped.insert((ns.clone(), key.clone()), val.clone());
        }
    }
    let roots = root_addresses_for_scope(scope)?;
    for addr in roots {
        if !scoped.contains_key(&addr) {
            if let Some(val) = json.get(&addr) {
                scoped.insert(addr, val.clone());
            }
        }
    }
    loop {
        let mut deps = BTreeSet::new();
        for ((ns, key), val) in &scoped {
            expand_one_doc_dependencies(ns, key, val, scope, capacity.kv_max_entries, &mut deps)?;
        }
        let mut added = false;
        for addr in deps {
            if !eligible.contains(addr.0.as_str()) || scoped.contains_key(&addr) {
                continue;
            }
            if let Some(val) = json.get(&addr) {
                scoped.insert(addr, val.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    Ok(scoped.into_keys().collect())
}

pub(crate) fn collect_scoped_json_addresses_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &MemoryArchiveScope,
    include_private: bool,
    capacity: StoreCapacityBudget,
) -> Result<BTreeMap<(String, String), Value>> {
    let mut all = BTreeMap::new();
    for ns in archive_json_namespaces() {
        let Some(spec) = lookup_json_namespace(ns) else {
            continue;
        };
        if !include_private && spec.archive_policy.is_private_only_namespace() {
            continue;
        }
        for (k, v) in snap.list_json_prefix(ns, "")? {
            if !include_private
                && spec.archive_policy.is_per_document_privacy()
                && super::disclosure::snapshot_doc_requires_private_export(ns, &v)
            {
                continue;
            }
            if json_document_belongs_to_scope(ns, &k, &v, scope) {
                all.insert((ns.to_string(), k), v);
            }
        }
    }
    let mut deps = BTreeSet::new();
    for addr in root_addresses_for_scope(scope)? {
        if !all.contains_key(&addr) {
            if let Some(v) = snap.get_json(&addr.0, &addr.1)? {
                all.insert(addr, v);
            }
        }
    }
    loop {
        deps.clear();
        for ((ns, k), v) in &all {
            expand_one_doc_dependencies(ns, k, v, scope, capacity.kv_max_entries, &mut deps)?;
        }
        let mut added = false;
        for addr in &deps {
            if all.contains_key(addr) {
                continue;
            }
            let Some(spec) = lookup_json_namespace(&addr.0) else {
                continue;
            };
            if !spec.archive_policy.is_archive_eligible()
                || (!include_private && spec.archive_policy.is_private_only_namespace())
            {
                continue;
            }
            if let Some(v) = snap.get_json(&addr.0, &addr.1)? {
                if !include_private
                    && spec.archive_policy.is_per_document_privacy()
                    && super::disclosure::snapshot_doc_requires_private_export(&addr.0, &v)
                {
                    continue;
                }
                all.insert(addr.clone(), v);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    Ok(all)
}

pub(crate) fn validate_scoped_snapshot_ownership(
    snapshot: &StoreSnapshot,
    scope: &MemoryArchiveScope,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    let flat: BTreeMap<(String, String), Value> = snapshot
        .json
        .iter()
        .flat_map(|(ns, m)| {
            m.iter()
                .map(move |(k, v)| ((ns.clone(), k.clone()), v.clone()))
        })
        .collect_btree_map();
    let owned = collect_scoped_json_addresses_in_map(&flat, scope, capacity)?;
    for addr in flat.keys() {
        if !owned.contains(addr) {
            return Err(Error::config(
                "memory_space_export",
                format!(
                    "projection contains unowned or cross-scope document: {}/{}",
                    addr.0, addr.1
                ),
            ));
        }
    }
    Ok(())
}
