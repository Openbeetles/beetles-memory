//! Governed evidence exact reads, recall owner scope bindings, archive recall index planning,
//! and derived-memory-ref closure helpers.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    governed_evidence_source_ref_from_document, validate_governed_evidence_document,
    validate_governed_evidence_source_ref, ConversationKey, DerivedMemoryPlane, DerivedMemoryRef,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, TranscriptTurnHeader,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::transcript_store::keys::transcript_derived_ref_storage_key;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::index::{
    decode_typed_recall_index, next_entry_revision, recall_index_namespace_for_blob_owner,
    recall_index_namespace_for_json_owner, replace_recall_index_address, ArchiveRecallAddress,
    ConversationTranscriptAuxManifest, RecallIndexAddress, RecallIndexAddressKind,
    TypedRecallIndex,
};
use super::manifests::{
    governed_evidence_source_claim_manifest_key, recall_owner_scope_binding_key,
    GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
    RecallOwnerScopeBinding, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
    RECALL_OWNER_SCOPE_BINDING_NAMESPACE,
};
use super::{RecallReadMetrics, RecallStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GovernedEvidenceExactReadRequest {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub owner_keys: Vec<String>,
    pub include_all_manifest_bindings: bool,
    pub allow_missing_manifest_for_empty_scope: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GovernedEvidenceOwnerClaimRead {
    pub owner_key: String,
    pub owner: Option<Value>,
    pub claim_key: Option<String>,
    pub claim: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GovernedEvidenceScopeIndexReceipt {
    pub owner_count: usize,
    pub claim_count: usize,
    pub owner_keys_digest: String,
    pub claim_keys_digest: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GovernedEvidenceExactReadResult {
    pub manifest: Option<GovernedEvidenceSourceClaimManifest>,
    pub reads: Vec<GovernedEvidenceOwnerClaimRead>,
    pub scope_index: GovernedEvidenceScopeIndexReceipt,
    pub metrics: RecallReadMetrics,
}

impl RecallStore {
    pub(crate) fn read_governed_evidence_exact(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        request: &GovernedEvidenceExactReadRequest,
    ) -> Result<GovernedEvidenceExactReadResult> {
        let stage = "governed_evidence_exact_read_admission";
        self.validate_request_budget(runtime_budget, stage)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        self.storage()
            .with_snapshot(|snap| read_governed_evidence_exact_in_snapshot(snap, capacity, request))
    }

    pub(crate) fn read_governed_evidence_owners_by_keys(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        owner_keys: &[String],
    ) -> Result<BTreeMap<String, Value>> {
        if owner_keys.is_empty() {
            return Ok(BTreeMap::new());
        }
        let stage = "governed_evidence_owner_probe_admission";
        self.validate_request_budget(runtime_budget, stage)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        if owner_keys.len() > capacity.kv_max_entries {
            return Err(budget_error(
                "governed evidence owner probe exceeds request entry budget",
            ));
        }
        self.storage().with_snapshot(|snap| {
            snap.get_json_batch(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, owner_keys)
        })
    }
}

pub(crate) fn read_governed_evidence_exact_in_snapshot(
    snap: &dyn StorageSnapshot,
    capacity: StoreCapacityBudget,
    request: &GovernedEvidenceExactReadRequest,
) -> Result<GovernedEvidenceExactReadResult> {
    let stage = "governed_evidence_exact_read";
    if request.memory_space_id.trim().is_empty()
        || request.mounted_subject_id.trim().is_empty()
        || request.memory_space_id != request.memory_space_id.trim()
        || request.mounted_subject_id != request.mounted_subject_id.trim()
    {
        return Err(Error::config(stage, "exact read scope is not canonical"));
    }
    let mut requested_owner_keys = request.owner_keys.clone();
    if requested_owner_keys
        .iter()
        .any(|key| key.trim().is_empty() || key != key.trim())
    {
        return Err(Error::config(
            stage,
            "exact read owner key is not canonical",
        ));
    }
    requested_owner_keys.compact_sort();
    if requested_owner_keys
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(Error::config(
            stage,
            "exact read owner keys contain duplicates",
        ));
    }

    let mut metrics = RecallReadMetrics::default();
    let manifest_key = governed_evidence_source_claim_manifest_key(
        &request.memory_space_id,
        &request.mounted_subject_id,
    )?;
    let manifest_raw = snap.get_json(
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        &manifest_key,
    )?;
    charge_read_metric(&mut metrics, capacity, manifest_raw.as_ref())?;
    let manifest = manifest_raw
        .map(|v| {
            bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceClaimManifest>(v)
                .map_err(|e| Error::config(stage, format!("invalid evidence manifest: {e}")))
        })
        .transpose()?;

    if let Some(m) = manifest.as_ref() {
        m.validate_exact(
            &request.memory_space_id,
            &request.mounted_subject_id,
            m.owner_claim_bindings.clone(),
            capacity.kv_max_entries.max(1),
        )?;
    } else if !request.allow_missing_manifest_for_empty_scope {
        return Err(Error::config(
            stage,
            "governed evidence source claim manifest is missing",
        ));
    }

    let mut target_owners = BTreeSet::new();
    for key in requested_owner_keys {
        target_owners.insert(key);
    }
    if request.include_all_manifest_bindings {
        if let Some(m) = manifest.as_ref() {
            for binding in &m.owner_claim_bindings {
                target_owners.insert(binding.owner_physical_key.clone());
            }
        }
    }

    let owner_keys_vec: Vec<String> = target_owners.iter().cloned().collect();
    let owner_map = snap.get_json_batch(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &owner_keys_vec)?;
    let mut claim_keys_to_read = Vec::new();
    let mut expected_claims: BTreeMap<String, Option<String>> = BTreeMap::new();

    for owner_key in &owner_keys_vec {
        let owner_val = owner_map.get(owner_key);
        charge_read_metric(&mut metrics, capacity, owner_val)?;
        let binding = manifest
            .as_ref()
            .and_then(|m| m.binding_for_owner(owner_key));
        match (owner_val, binding) {
            (Some(v), Some(b)) => {
                let doc: GovernedEvidenceDocument =
                    bm_core::compact_runtime::json::from_value_ref(v).map_err(|e| {
                        Error::config(stage, format!("invalid evidence document {owner_key}: {e}"))
                    })?;
                validate_governed_evidence_document(&doc)
                    .map_err(|e| Error::config(stage, format!("invalid evidence owner: {e:?}")))?;
                let expected_ref = governed_evidence_source_ref_from_document(&doc)?;
                if expected_ref.physical_key != b.claim_physical_key {
                    return Err(Error::config(
                        stage,
                        "evidence document claim key differs from manifest binding",
                    ));
                }
                claim_keys_to_read.push(b.claim_physical_key.clone());
                expected_claims.insert(owner_key.clone(), Some(b.claim_physical_key.clone()));
            }
            (Some(_), None) => {
                return Err(Error::config(
                    stage,
                    "present evidence owner is unbound by its scope manifest",
                ));
            }
            (None, Some(_)) => {
                return Err(Error::config(
                    stage,
                    "manifest binding references a missing evidence owner",
                ));
            }
            (None, None) => {
                expected_claims.insert(owner_key.clone(), None);
            }
        }
    }

    let claim_map =
        snap.get_json_batch(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE, &claim_keys_to_read)?;
    let mut reads = Vec::with_capacity(owner_keys_vec.len());
    for owner_key in owner_keys_vec {
        let owner = owner_map.get(&owner_key).cloned();
        let claim_key = expected_claims.get(&owner_key).cloned().flatten();
        let claim = match claim_key.as_deref() {
            Some(ck) => {
                let cval = claim_map.get(ck);
                charge_read_metric(&mut metrics, capacity, cval)?;
                let cval = cval.ok_or_else(|| {
                    Error::config(stage, "manifest evidence source claim is missing")
                })?;
                let doc: GovernedEvidenceDocument = bm_core::compact_runtime::json::from_value_ref(
                    owner.as_ref().expect("owner present when claim present"),
                )
                .map_err(|e| Error::config(stage, e.to_string()))?;
                let claim_doc: GovernedEvidenceSourceRef =
                    bm_core::compact_runtime::json::from_value_ref(cval)
                        .map_err(|e| Error::config(stage, e.to_string()))?;
                validate_governed_evidence_source_ref(&doc, &claim_doc)
                    .map_err(|e| Error::config(stage, format!("{e:?}")))?;
                if let Some(m) = manifest.as_ref() {
                    let expected =
                        GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim_doc)?;
                    if m.binding_for_owner(&owner_key) != Some(&expected) {
                        return Err(Error::config(
                            stage,
                            "manifest evidence binding differs from committed owner claim",
                        ));
                    }
                }
                Some(cval.clone())
            }
            None => None,
        };
        reads.push(GovernedEvidenceOwnerClaimRead {
            owner_key,
            owner,
            claim_key,
            claim,
        });
    }

    let scope_index =
        manifest
            .as_ref()
            .map_or_else(GovernedEvidenceScopeIndexReceipt::default, |m| {
                GovernedEvidenceScopeIndexReceipt {
                    owner_count: m.owner_count,
                    claim_count: m.claim_count,
                    owner_keys_digest: m.owner_keys_digest.clone(),
                    claim_keys_digest: m.claim_keys_digest.clone(),
                }
            });

    Ok(GovernedEvidenceExactReadResult {
        manifest,
        reads,
        scope_index,
        metrics,
    })
}

fn charge_read_metric(
    metrics: &mut RecallReadMetrics,
    capacity: StoreCapacityBudget,
    value: Option<&Value>,
) -> Result<()> {
    metrics.entry_count = metrics
        .entry_count
        .checked_add(1)
        .ok_or_else(|| budget_error("evidence read entry count overflow"))?;
    if metrics.entry_count > capacity.kv_max_entries {
        return Err(budget_error(
            "evidence exact read exceeds request entry budget",
        ));
    }
    if let Some(v) = value {
        let len = bm_core::compact_runtime::json::to_vec(v)
            .map_err(|e| Error::config("governed_evidence_exact_read", e.to_string()))?
            .len();
        metrics.json_doc_count = metrics.json_doc_count.saturating_add(1);
        metrics.json_bytes = metrics
            .json_bytes
            .checked_add(len)
            .ok_or_else(|| budget_error("evidence read byte count overflow"))?;
        if metrics.json_bytes > capacity.snapshot_max_bytes {
            return Err(budget_error(
                "evidence exact read exceeds request byte budget",
            ));
        }
    }
    Ok(())
}

/// Appends OCC-protected `RecallOwnerScopeBinding` upserts/deletes to `batch` for every
/// recall-indexed owner mutated in the batch. Rejects cross-subject hijacking and skips
/// open (unsettled) transcript turns.
#[inline(never)]
pub(crate) fn append_recall_owner_scope_binding_closure(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    batch: &mut WriteBatch,
) -> Result<()> {
    let mut plans = Vec::new();
    let mut seen = BTreeSet::new();
    for mutation in &batch.mutations {
        let plan = match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if recall_index_namespace_for_json_owner(namespace).is_some() => {
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    && value.pointer("/turn_phase/phase").and_then(|v| v.as_str()) == Some("open")
                {
                    None
                } else {
                    let digest =
                        RecallIndexAddress::json(namespace, key, 1, 0, value)?.content_sha256;
                    Some(("json", namespace.as_str(), key.as_str(), Some(digest)))
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if recall_index_namespace_for_json_owner(namespace).is_some() =>
            {
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    && snap
                        .get_json(namespace, key)?
                        .as_ref()
                        .and_then(|v| v.pointer("/turn_phase/phase"))
                        .and_then(|v| v.as_str())
                        == Some("open")
                {
                    None
                } else {
                    Some(("json", namespace.as_str(), key.as_str(), None))
                }
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } if recall_index_namespace_for_blob_owner(namespace).is_some() => {
                let digest = RecallIndexAddress::blob(namespace, key, 1, 0, bytes)?.content_sha256;
                Some(("blob", namespace.as_str(), key.as_str(), Some(digest)))
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key }
                if recall_index_namespace_for_blob_owner(namespace).is_some() =>
            {
                Some(("blob", namespace.as_str(), key.as_str(), None))
            }
            _ => None,
        };
        let Some((owner_kind, owner_namespace, owner_key, content_digest)) = plan else {
            continue;
        };
        let identity = (
            owner_kind.to_string(),
            owner_namespace.to_string(),
            owner_key.to_string(),
        );
        if !seen.insert(identity.clone()) {
            return Err(Error::config(
                "recall_owner_scope_binding",
                "one transaction cannot mutate the same recall owner twice",
            ));
        }
        plans.push((identity.0, identity.1, identity.2, content_digest));
    }

    for (owner_kind, owner_namespace, owner_key, content_digest) in plans {
        let binding_key =
            recall_owner_scope_binding_key(&owner_kind, &owner_namespace, &owner_key)?;
        let previous = snap.get_json(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?;
        batch.preconditions.push(match previous.clone() {
            Some(expected) => Precondition::JsonExact {
                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                key: binding_key.clone(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                key: binding_key.clone(),
            },
        });
        match content_digest {
            Some(content_digest) => {
                if let Some(prev_val) = previous {
                    let prev: RecallOwnerScopeBinding =
                        bm_core::compact_runtime::json::from_value(prev_val).map_err(|e| {
                            Error::config(
                                "recall_owner_scope_binding",
                                format!("existing binding decode failed: {e}"),
                            )
                        })?;
                    prev.validate()?;
                    if prev.memory_space_id != memory_space_id
                        || prev.mounted_subject_id != mounted_subject_id
                    {
                        return Err(Error::config(
                            "recall_owner_scope_binding",
                            "recall owner is already bound to another exact subject scope",
                        ));
                    }
                }
                let binding = RecallOwnerScopeBinding::build(
                    memory_space_id,
                    mounted_subject_id,
                    &owner_kind,
                    &owner_namespace,
                    &owner_key,
                    &content_digest,
                )?;
                batch.mutations.push(Mutation::PutJson {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key,
                    value: bm_core::compact_runtime::json::to_value(binding)
                        .map_err(|e| Error::config("recall_owner_scope_binding", e.to_string()))?,
                });
            }
            None => {
                let Some(prev_val) = previous else {
                    if owner_kind == "json" {
                        let expected_pre = batch.preconditions.iter().find_map(|p| match p {
                            Precondition::JsonExact {
                                namespace,
                                key,
                                expected,
                            } if namespace == &owner_namespace && key == &owner_key => {
                                Some(Some(expected))
                            }
                            Precondition::JsonAbsent { namespace, key }
                                if namespace == &owner_namespace && key == &owner_key =>
                            {
                                Some(None)
                            }
                            _ => None,
                        });
                        if let Some(expected) = expected_pre {
                            if snap.get_json(&owner_namespace, &owner_key)?.as_ref() != expected {
                                return Err(Error::conflict(
                                    "memory_write_transaction_precondition_failed",
                                    format!(
                                        "json precondition failed for {owner_namespace}/{owner_key}"
                                    ),
                                ));
                            }
                        }
                    }
                    return Err(Error::config(
                        "recall_owner_scope_binding",
                        "recall owner delete requires an existing exact scope binding",
                    ));
                };
                let prev: RecallOwnerScopeBinding =
                    bm_core::compact_runtime::json::from_value(prev_val).map_err(|e| {
                        Error::config(
                            "recall_owner_scope_binding",
                            format!("existing binding decode failed: {e}"),
                        )
                    })?;
                prev.validate()?;
                if prev.memory_space_id != memory_space_id
                    || prev.mounted_subject_id != mounted_subject_id
                {
                    return Err(Error::config(
                        "recall_owner_scope_binding",
                        "recall owner delete scope differs from its exact binding",
                    ));
                }
                batch.mutations.push(Mutation::DeleteJson {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key,
                });
            }
        }
    }
    Ok(())
}

/// Plans an `ArchiveRecallAddress` upsert mutation + precondition for a scoped owner address.
pub(crate) fn plan_archive_index_upsert_for_scope(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    mut address: RecallIndexAddress,
) -> Result<(Mutation, Precondition)> {
    let key = ArchiveRecallAddress::key(
        memory_space_id,
        mounted_subject_id,
        address.kind,
        &address.namespace,
        &address.key,
    )?;
    let before = snap.get_json(ArchiveRecallAddress::NAMESPACE, &key)?;
    let previous = before
        .clone()
        .map(|v| decode_typed_recall_index::<ArchiveRecallAddress>(&key, v))
        .transpose()?;
    let revision = previous.as_ref().map_or(Ok(1), |row| {
        row.revision
            .checked_add(1)
            .ok_or_else(|| Error::config("archive_recall_address", "revision exhausted"))
    })?;
    address.revision = revision;
    let next =
        ArchiveRecallAddress::from_address(revision, memory_space_id, mounted_subject_id, address)?;
    let value = bm_core::compact_runtime::json::to_value(next)
        .map_err(|e| Error::config("archive_recall_manifest", e.to_string()))?;
    let precondition = match before {
        Some(expected) => Precondition::JsonExact {
            namespace: ArchiveRecallAddress::NAMESPACE.to_string(),
            key: key.clone(),
            expected,
        },
        None => Precondition::JsonAbsent {
            namespace: ArchiveRecallAddress::NAMESPACE.to_string(),
            key: key.clone(),
        },
    };
    Ok((
        Mutation::PutJson {
            namespace: ArchiveRecallAddress::NAMESPACE.to_string(),
            key,
            value,
        },
        precondition,
    ))
}

/// Plans atomic blob put + `ArchiveRecallAddress` + `RecallOwnerScopeBinding` closure.
pub(crate) fn plan_archive_blob_put(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    namespace: &str,
    key: &str,
    bytes: &[u8],
    now_secs: u64,
    batch: &mut WriteBatch,
) -> Result<()> {
    let address = RecallIndexAddress::blob(namespace, key, 1, now_secs, bytes)?;
    let (idx_mut, idx_pre) =
        plan_archive_index_upsert_for_scope(snap, memory_space_id, mounted_subject_id, address)?;
    batch.preconditions.push(idx_pre);
    batch.mutations.push(Mutation::PutBlob {
        namespace: namespace.to_string(),
        key: key.to_string(),
        bytes: bytes.to_vec(),
    });
    batch.mutations.push(idx_mut);
    append_recall_owner_scope_binding_closure(snap, memory_space_id, mounted_subject_id, batch)?;
    Ok(())
}

/// Appends `ConversationTranscriptAuxManifest` closure mutations for any
/// `conversation_transcript_derived_ref` puts present in `batch`.
pub(crate) fn append_conversation_derived_ref_recall_index_closure(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    mounted_subject_id: &str,
    channel_id: &str,
    conversation_id: Option<&str>,
    canonical_updated_at: u64,
    batch: &mut WriteBatch,
) -> Result<BTreeSet<String>> {
    let mut bound_aux = BTreeSet::new();
    let mut groups =
        BTreeMap::<(String, String, String, String, String), Vec<(String, Value, bool)>>::new();
    for mutation in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        else {
            continue;
        };
        if namespace != "conversation_transcript_derived_ref" {
            continue;
        }
        let derived: DerivedMemoryRef = bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|e| Error::config("conversation_recall_manifest", e.to_string()))?;
        let subject_id = exact_derived_owner_subject(&derived)?.to_owned();
        if derived.source.memory_space_id != memory_space_id || subject_id != mounted_subject_id {
            return Err(Error::config(
                "conversation_recall_manifest",
                "derived memory ref owner does not match the transaction scope",
            ));
        }
        let bound = (derived.source.channel_id != channel_id
            || conversation_id != Some(derived.source.conversation_id.as_str()))
            && private_fact_link_in_batch(batch, mounted_subject_id, &derived, key)?;
        groups
            .entry((
                derived.source.memory_space_id,
                derived.source.channel_id,
                derived.source.conversation_id,
                derived.source.turn_id,
                subject_id,
            ))
            .or_default()
            .push((key.clone(), value.clone(), bound));
    }

    for ((space, ch, conv, turn_id, subject), owners) in groups {
        let conv_key = ConversationKey::new(space, ch, conv)?;
        let manifest_key = ConversationTranscriptAuxManifest::build(
            1,
            &conv_key.memory_space_id,
            &subject,
            &conv_key.channel_id,
            &conv_key.conversation_id,
            &turn_id,
            std::iter::empty(),
        )?
        .physical_key;
        let existing_pos = batch.mutations.iter().position(|m| {
            matches!(
                m,
                Mutation::PutJson { namespace, key, .. }
                    if namespace == ConversationTranscriptAuxManifest::NAMESPACE && key == &manifest_key
            )
        });
        let (before, revision, mut entries) = if let Some(pos) = existing_pos {
            let Mutation::PutJson { value, .. } = &batch.mutations[pos] else {
                unreachable!()
            };
            let pending = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                &manifest_key,
                value.clone(),
            )?;
            (None, pending.revision, pending.entries)
        } else {
            let before =
                snap.get_json(ConversationTranscriptAuxManifest::NAMESPACE, &manifest_key)?;
            let previous = before
                .clone()
                .map(|v| {
                    decode_typed_recall_index::<ConversationTranscriptAuxManifest>(&manifest_key, v)
                })
                .transpose()?;
            let rev = previous
                .as_ref()
                .map(|i| i.revision.saturating_add(1))
                .unwrap_or(1);
            let entries = previous.map(|i| i.entries).unwrap_or_default();
            (before, rev, entries)
        };
        if existing_pos.is_none() && owners.iter().all(|(_, _, bound)| *bound) {
            bound_aux.insert(manifest_key.clone());
        }
        for (owner_key, value, _) in owners {
            let address = RecallIndexAddress::json(
                "conversation_transcript_derived_ref",
                &owner_key,
                next_entry_revision(
                    &entries,
                    RecallIndexAddressKind::Json,
                    "conversation_transcript_derived_ref",
                    &owner_key,
                ),
                canonical_updated_at,
                &value,
            )?;
            entries = replace_recall_index_address(&entries, address);
        }
        let next = ConversationTranscriptAuxManifest::build(
            revision,
            &conv_key.memory_space_id,
            &subject,
            &conv_key.channel_id,
            &conv_key.conversation_id,
            &turn_id,
            entries,
        )?;
        let next_value = bm_core::compact_runtime::json::to_value(next)
            .map_err(|e| Error::config("conversation_transcript_aux", e.to_string()))?;
        if let Some(pos) = existing_pos {
            if let Mutation::PutJson { value, .. } = &mut batch.mutations[pos] {
                *value = next_value;
            }
        } else {
            batch.preconditions.push(match before {
                Some(expected) => Precondition::JsonExact {
                    namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                    key: manifest_key.clone(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                    key: manifest_key.clone(),
                },
            });
            batch.mutations.push(Mutation::PutJson {
                namespace: ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                key: manifest_key,
                value: next_value,
            });
        }
    }
    Ok(bound_aux)
}

pub(crate) fn private_fact_link_in_batch(
    batch: &WriteBatch,
    subject_id: &str,
    derived: &DerivedMemoryRef,
    physical_key: &str,
) -> Result<bool> {
    let prefix = match derived.plane {
        DerivedMemoryPlane::LongTerm => "long_term:",
        DerivedMemoryPlane::SharedFact => "shared_fact:",
        _ => return Ok(false),
    };
    if derived.store_key.strip_prefix(prefix).is_none() {
        return Ok(false);
    }
    let source = &derived.source;
    let conversation = ConversationKey::new(
        &source.memory_space_id,
        &source.channel_id,
        &source.conversation_id,
    )?;
    if transcript_derived_ref_storage_key(&conversation, subject_id, derived)? != physical_key {
        return Ok(false);
    }
    let turn_key =
        TranscriptTurnHeader::storage_key_for(&conversation, subject_id, &source.turn_id);
    Ok(batch.preconditions.iter().any(|p| {
        matches!(
            p,
            Precondition::JsonExact { namespace, key, .. }
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && key == &turn_key
        )
    }))
}

fn exact_derived_owner_subject(derived: &DerivedMemoryRef) -> Result<&str> {
    match (
        derived.subject_id.as_deref(),
        derived.source.subject_id.as_deref(),
    ) {
        (Some(owner), Some(source)) if owner == source && !owner.trim().is_empty() => Ok(owner),
        (Some(owner), None) if !owner.trim().is_empty() => Ok(owner),
        (None, Some(source)) if !source.trim().is_empty() => Ok(source),
        _ => Err(Error::config(
            "conversation_recall_manifest",
            "derived memory ref is missing an exact subject owner",
        )),
    }
}
