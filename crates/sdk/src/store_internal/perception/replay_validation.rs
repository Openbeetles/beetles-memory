#![allow(unused_imports)]
use super::*;

pub(super) fn validate_replay_owner_in_store(
    platform: &StorePlatform,
    owner: &PerceptionReplayOwnerV1,
    source: &PerceptionEpisodeSourceRef,
    source_kind: PerceptionSourceKind,
    target_relationship_id: Option<&str>,
) -> Result<Vec<StoreJsonPrecondition>> {
    match owner {
        PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
            let key = ConversationKey::new(
                &reference.memory_space_id,
                &reference.channel_id,
                &reference.conversation_id,
            )?;
            let owner_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &source.subject_id,
                &reference.turn_id,
            );
            let value = platform
                .read_json_docs_by_keys(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    std::slice::from_ref(&owner_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("replay Transcript owner is missing"))?
                .value;
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if !header.turn_phase.is_settled()
                || !replay_relationship_allowed(source, target_relationship_id, None)
                || header.mounted_relationship_id != source.relationship_id
                || !reference.is_available_in_header(&header)
            {
                return Err(invalid("replay Transcript message is no longer available"));
            }
            let message_id = reference
                .message_id
                .as_deref()
                .ok_or_else(|| invalid("replay Transcript lacks message id"))?;
            let source_usage = header
                .perception_source_uses
                .iter()
                .find(|usage| usage.source == *source)
                .ok_or_else(|| invalid("replay Transcript lacks exact visual source"))?;
            let summary = header
                .settled_summary
                .as_ref()
                .ok_or_else(|| invalid("replay Transcript lacks settled summary"))?;
            let assistant_affected = summary.message_refs.iter().any(|item| {
                item.settlement.is_some()
                    && item.message_id == message_id
                    && item.item_seq >= source_usage.first_affected_item_seq
            });
            let user_attachment = source_kind == PerceptionSourceKind::HumanUserSharedMedia
                && summary.message_refs.iter().any(|message| {
                    message.settlement.is_none() && message.message_id == message_id
                });
            if !assistant_affected && !user_attachment {
                return Err(invalid("replay message predates visual source effect"));
            }
            Ok(vec![StoreJsonPrecondition::Exact {
                namespace:
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        .into(),
                key: owner_key,
                value,
            }])
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let owner_ref = bm_core::memory::GovernedMemoryOwnerRef::new(
                bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                owner_id.clone(),
            );
            let head_key = bm_core::memory::long_term_version_head_key(
                &source.memory_space_id,
                &source.memory_space_id,
                &owner_ref,
            )?;
            let material_key = bm_core::memory::long_term_version_material_key(
                &source.memory_space_id,
                &source.memory_space_id,
                &owner_ref,
                *owner_revision,
            )?;
            let head_value = platform
                .read_json_docs_by_keys(
                    crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                    std::slice::from_ref(&head_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("replay long-term head is missing"))?
                .value;
            let material_value = platform
                .read_json_docs_by_keys(
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    std::slice::from_ref(&material_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("replay long-term material is missing"))?
                .value;
            let head: bm_core::memory::LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value(head_value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(material_value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if !head.validate_contract().accepted
                || !material.validate_contract().accepted
                || head.owner_ref != owner_ref
                || head.current_revision != *owner_revision
                || head.terminal_transition_ref.is_some()
                || material.owner_ref != owner_ref
                || material.owner_revision != *owner_revision
                || !material.governed_content.transcript_sources.is_empty()
                || !material
                    .governed_content
                    .perception_sources
                    .contains(source)
                || !replay_relationship_allowed(
                    source,
                    target_relationship_id,
                    Some(material.governed_content.source_scope),
                )
                || !head.retained_revision_digests.iter().any(|entry| {
                    entry.owner_revision == *owner_revision
                        && entry.content_digest == material.content_digest
                })
            {
                return Err(invalid(
                    "replay long-term owner is not current visual evidence",
                ));
            }
            Ok(vec![
                StoreJsonPrecondition::Exact {
                    namespace: crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: head_key,
                    value: head_value,
                },
                StoreJsonPrecondition::Exact {
                    namespace: crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: material_key,
                    value: material_value,
                },
            ])
        }
    }
}

pub(super) fn replay_owner_available_in_state(
    state: &BackendTransactionState,
    owner: &PerceptionReplayOwnerV1,
    source: &PerceptionEpisodeSourceRef,
    source_kind: PerceptionSourceKind,
    target_relationship_id: Option<&str>,
) -> Result<bool> {
    let addresses = replay_owner_addresses(owner, source)?;
    match owner {
        PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
            let Some(value) = state.json.get(&addresses[0]) else {
                return Ok(false);
            };
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if !header.turn_phase.is_settled() {
                return Ok(false);
            }
            let Some(message_id) = reference.message_id.as_deref() else {
                return Ok(false);
            };
            let Some(usage) = header
                .perception_source_uses
                .iter()
                .find(|usage| usage.source == *source)
            else {
                return Ok(false);
            };
            let Some(summary) = header.settled_summary.as_ref() else {
                return Ok(false);
            };
            let assistant_affected = summary.message_refs.iter().any(|item| {
                item.settlement.is_some()
                    && item.message_id == message_id
                    && item.item_seq >= usage.first_affected_item_seq
            });
            let user_attachment = source_kind == PerceptionSourceKind::HumanUserSharedMedia
                && summary.message_refs.iter().any(|message| {
                    message.settlement.is_none() && message.message_id == message_id
                });
            Ok(
                replay_relationship_allowed(source, target_relationship_id, None)
                    && header.mounted_relationship_id == source.relationship_id
                    && reference.is_available_in_header(&header)
                    && (assistant_affected || user_attachment),
            )
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let (Some(head_value), Some(material_value)) =
                (state.json.get(&addresses[0]), state.json.get(&addresses[1]))
            else {
                return Ok(false);
            };
            let head: bm_core::memory::LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value(head_value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(material_value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            let owner_ref = bm_core::memory::GovernedMemoryOwnerRef::new(
                bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                owner_id.clone(),
            );
            Ok(head.validate_contract().accepted
                && material.validate_contract().accepted
                && head.owner_ref == owner_ref
                && head.current_revision == *owner_revision
                && head.terminal_transition_ref.is_none()
                && material.owner_ref == owner_ref
                && material.owner_revision == *owner_revision
                && material.governed_content.transcript_sources.is_empty()
                && material
                    .governed_content
                    .perception_sources
                    .contains(source)
                && replay_relationship_allowed(
                    source,
                    target_relationship_id,
                    Some(material.governed_content.source_scope),
                )
                && head.retained_revision_digests.iter().any(|entry| {
                    entry.owner_revision == *owner_revision
                        && entry.content_digest == material.content_digest
                }))
        }
    }
}

pub(super) fn validate_replayed_source_in_state(
    state: &BackendTransactionState,
    source: &PerceptionEpisodeSourceRef,
    owner: &PerceptionReplayOwnerV1,
    target_relationship_id: Option<&str>,
) -> Result<()> {
    let episode_key = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    if state.json.contains_key(&(
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
        episode_key.clone(),
    )) {
        return Err(invalid("replayed episode is withdrawn"));
    }
    let episode_value = state
        .json
        .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), episode_key))
        .ok_or_else(|| invalid("replayed episode is missing"))?;
    let episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value(episode_value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    episode.validate_contract()?;
    if episode.source_ref()? != *source {
        return Err(invalid("replayed episode source digest differs"));
    }
    let identity_key = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    let historical_value = state
        .json
        .get(&(
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?,
        ))
        .ok_or_else(|| invalid("replayed episode lacks historical authorization"))?;
    let historical: PerceptionHistoricalAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(historical_value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    historical.validate_episode(&episode)?;
    if state.json.contains_key(&(
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
        identity_key,
    )) || !replay_owner_available_in_state(
        state,
        owner,
        source,
        episode.source_kind,
        target_relationship_id,
    )? {
        return Err(invalid(
            "replayed source or upstream owner is no longer available",
        ));
    }
    Ok(())
}

pub(super) fn validate_transcript_external_visual_inventory(
    state: &BackendTransactionState,
    header: &bm_core::memory::TranscriptTurnHeader,
) -> Result<()> {
    let mut actual_host = BTreeSet::new();
    let mut actual_replay = BTreeSet::new();
    for usage in &header.perception_source_uses {
        match &usage.delivery {
            PerceptionReplyEvidenceV1::HostAttested { receipt_digest } => {
                actual_host.insert((usage.source.clone(), receipt_digest.clone()));
            }
            PerceptionReplyEvidenceV1::ReplayedOwner { owner } => {
                actual_replay.insert((usage.source.clone(), owner.clone()));
            }
            PerceptionReplyEvidenceV1::BeetleObservation { .. } => {}
        }
    }
    let Some(manifest) = &header.external_content_manifest else {
        return Ok(());
    };
    manifest.validate_against_header(header)?;
    let mut declared_host = BTreeSet::new();
    let mut declared_replay = BTreeSet::new();
    for usage in &manifest.uses {
        match usage {
            TranscriptExternalContentUseV1::Visual {
                source,
                input_id,
                packet_id,
                request_sha256,
                receipt_digest,
                ..
            } => {
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if state
                    .json
                    .contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.clone()))
                {
                    return Err(invalid("external visual source was withdrawn"));
                }
                let value = state
                    .json
                    .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key))
                    .ok_or_else(|| invalid("external visual source episode is absent"))?;
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                let delivery = episode
                    .delivery
                    .as_ref()
                    .ok_or_else(|| invalid("external visual source lacks host delivery"))?;
                if episode.source_ref()? != *source
                    || delivery.input_id != *input_id
                    || delivery.packet_id != *packet_id
                    || delivery.final_request_sha256 != *request_sha256
                    || delivery.receipt_sha256 != *receipt_digest
                    || delivery.turn_id != header.turn_id
                {
                    return Err(invalid(
                        "external visual inventory differs from exact delivery",
                    ));
                }
                if !declared_host.insert((source.clone(), receipt_digest.clone())) {
                    return Err(invalid("external visual delivery is declared twice"));
                }
            }
            TranscriptExternalContentUseV1::ReplayedVisual { source, owner, .. } => {
                validate_replayed_source_in_state(
                    state,
                    source,
                    owner,
                    header.mounted_relationship_id.as_deref(),
                )?;
                if !declared_replay.insert((source.clone(), owner.clone())) {
                    return Err(invalid("external visual replay is declared twice"));
                }
            }
            TranscriptExternalContentUseV1::Other { .. } => {}
        }
    }
    if declared_host != actual_host || declared_replay != actual_replay {
        return Err(invalid(
            "external visual inventory omits or invents a source use",
        ));
    }
    Ok(())
}

pub(super) fn require_nonempty(value: &str, name: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > MAX_EPISODE_ID_LEN {
        return Err(invalid(format!("{name} is empty or over budget")));
    }
    Ok(())
}

pub(super) fn require_sha256(value: &str, name: &str) -> Result<()> {
    if value.len() != 71
        || !value.starts_with("sha256:")
        || !value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid(format!("{name} must be a sha256 digest")));
    }
    Ok(())
}

pub(super) fn invalid(message: impl Into<String>) -> Error {
    Error::invalid_input("perception_episode", message)
}

pub(super) fn append_live_long_term_edges(
    after: &BackendTransactionState,
    source: &PerceptionEpisodeSourceRef,
    edges: &mut Vec<PerceptionSourceDependentEdgeV1>,
) -> Result<()> {
    for ((namespace, key), value) in &after.json {
        if namespace != crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            continue;
        }
        let material: bm_core::memory::LongTermMemoryVersionMaterial =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if !material
            .governed_content
            .perception_sources
            .contains(source)
        {
            continue;
        }
        edges.push(PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            owner_key: key.clone(),
            owner_revision: Some(material.owner_revision),
            content_digest: format!("sha256:{}", material.content_digest),
        });
    }
    Ok(())
}

pub(super) fn live_soul_edges_for_source(
    json: &BTreeMap<(String, String), serde_json::Value>,
    source: &PerceptionEpisodeSourceRef,
) -> Result<Vec<PerceptionSourceDependentEdgeV1>> {
    use crate::store_internal::schema::{
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };
    use bm_core::memory::{
        SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulRevisionMaterialV1,
        SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    };
    let source_lineage = SubjectSoulSourceRefV1::Perception(source.clone());
    let mut edges = Vec::new();
    for ((namespace, manifest_key), value) in json {
        if namespace != SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        let manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        manifest
            .validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        if manifest.memory_space_id != source.memory_space_id
            || manifest.subject_id != source.subject_id
        {
            continue;
        }
        let head_value = json
            .get(&(
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                manifest_key.clone(),
            ))
            .ok_or_else(|| invalid("visual Soul manifest lacks lifecycle head"))?;
        let head: SubjectSoulLifecycleHeadV1 =
            bm_core::compact_runtime::json::from_value(head_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        head.validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        if head.memory_space_id != manifest.memory_space_id
            || head.subject_id != manifest.subject_id
            || head.soul_id != manifest.soul_id
            || head.generation != manifest.generation
            || head.scope_manifest_digest != manifest.closure_digest
        {
            return Err(invalid("visual Soul head and manifest disagree"));
        }
        if head.state == SubjectSoulLifecycleStateV1::Deleted {
            continue;
        }
        let mut has_live_revision = false;
        for entry in &manifest.entries {
            if entry.namespace != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                || !entry.source_lineage.contains(&source_lineage)
            {
                continue;
            }
            let material_value = json
                .get(&(entry.namespace.clone(), entry.physical_key.clone()))
                .ok_or_else(|| invalid("visual Soul revision material is missing"))?;
            let material: SubjectSoulRevisionMaterialV1 =
                bm_core::compact_runtime::json::from_value(material_value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            material
                .validate_contract()
                .map_err(|error| invalid(error.to_string()))?;
            if material.memory_space_id != manifest.memory_space_id
                || material.subject_id != manifest.subject_id
                || material.soul_id != manifest.soul_id
                || material.generation != manifest.generation
                || material.content_digest != entry.content_digest
                || material.source_lineage != entry.source_lineage
                || entry.revision != Some(material.revision)
            {
                return Err(invalid("visual Soul revision differs from manifest entry"));
            }
            if manifest.source_review.denies_revision(&material) {
                continue;
            }
            has_live_revision = true;
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::SoulRevision,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: None,
                owner_key: entry.physical_key.clone(),
                owner_revision: Some(material.revision),
                content_digest: format!("sha256:{}", material.content_digest),
            });
        }
        if has_live_revision {
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::SoulRoot,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: None,
                owner_key: manifest_key.clone(),
                owner_revision: Some(manifest.manifest_revision),
                content_digest: format!("sha256:{}", manifest.closure_digest),
            });
        }
    }
    Ok(edges)
}

/// Adds exact reverse edges for Soul material/manifest changes before the
/// enclosing Store intent is signed. Existing root mutations are rewritten in
/// place, so a visual turn that also creates its episode has one root Put.
pub(crate) fn append_perception_soul_source_closure(
    platform: &StorePlatform,
    mutations: &mut Vec<StoreMutation>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    use crate::store_internal::schema::{
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
    };
    use bm_core::memory::{
        SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    };
    let soul_mutations = mutations
        .iter()
        .filter(|mutation| match mutation {
            StoreMutation::PutJson { namespace, .. }
            | StoreMutation::DeleteJson { namespace, .. } => {
                namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                    || namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE
            }
            _ => false,
        })
        .collect::<Vec<_>>();
    if soul_mutations.is_empty() {
        return Ok(());
    }
    let mut scope_keys = BTreeSet::new();
    let mut material_keys = BTreeSet::new();
    let mut manifest_values = Vec::new();
    for mutation in &soul_mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE => {
                scope_keys.insert(key.clone());
                manifest_values.push(value.clone());
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE =>
            {
                scope_keys.insert(key.clone());
            }
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
                material_keys.insert(key.clone());
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                scope_keys.insert(crate::store_internal::schema::subject_soul_scope_key(
                    &material.memory_space_id,
                    &material.subject_id,
                    &material.soul_id,
                )?);
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE =>
            {
                material_keys.insert(key.clone());
                let old = platform
                    .read_json_docs_by_keys(namespace, std::slice::from_ref(key))?
                    .into_iter()
                    .next()
                    .ok_or_else(|| invalid("deleted Soul material is absent"))?;
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value(old.value)
                        .map_err(|error| invalid(error.to_string()))?;
                scope_keys.insert(crate::store_internal::schema::subject_soul_scope_key(
                    &material.memory_space_id,
                    &material.subject_id,
                    &material.soul_id,
                )?);
            }
            _ => {}
        }
    }
    let scope_keys = scope_keys.into_iter().collect::<Vec<_>>();
    let mut before = BTreeMap::new();
    for namespace in [
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        crate::store_internal::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    ] {
        for document in platform.read_json_docs_by_keys(namespace, &scope_keys)? {
            if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
                manifest_values.push(document.value.clone());
            }
            before.insert((document.namespace, document.key), document.value);
        }
    }
    for value in manifest_values {
        let manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| invalid(error.to_string()))?;
        manifest
            .validate_contract()
            .map_err(|error| invalid(error.to_string()))?;
        for entry in manifest.entries {
            if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                material_keys.insert(entry.physical_key);
            }
        }
    }
    let material_keys = material_keys.into_iter().collect::<Vec<_>>();
    for document in
        platform.read_json_docs_by_keys(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &material_keys)?
    {
        before.insert((document.namespace, document.key), document.value);
    }
    let mut after = before.clone();
    let mut affected = BTreeSet::<PerceptionEpisodeSourceRef>::new();
    {
        let mut add_sources = |namespace: &str, value: &serde_json::Value| -> Result<()> {
            let sources = if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                let material: SubjectSoulRevisionMaterialV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                material.source_lineage
            } else {
                let manifest: SubjectSoulScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                manifest
                    .entries
                    .into_iter()
                    .flat_map(|entry| entry.source_lineage)
                    .collect()
            };
            for source in sources {
                if let SubjectSoulSourceRefV1::Perception(source) = source {
                    source.validate_contract()?;
                    affected.insert(source);
                }
            }
            Ok(())
        };
        for mutation in &soul_mutations {
            let (namespace, key, next) = match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } => (namespace.as_str(), key.as_str(), Some(value)),
                StoreMutation::DeleteJson { namespace, key, .. } => {
                    (namespace.as_str(), key.as_str(), None)
                }
                _ => unreachable!(),
            };
            if let Some(previous) = before.get(&(namespace.into(), key.into())) {
                add_sources(namespace, previous)?;
            }
            if let Some(value) = next {
                add_sources(namespace, value)?;
                after.insert((namespace.into(), key.into()), (*value).clone());
            } else {
                after.remove(&(namespace.into(), key.into()));
            }
        }
    }
    drop(soul_mutations);
    for mutation in mutations.iter() {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace
                == crate::store_internal::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE =>
            {
                after.insert((namespace.clone(), key.clone()), value.clone());
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace
                    == crate::store_internal::schema::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE =>
            {
                after.remove(&(namespace.clone(), key.clone()));
            }
            _ => {}
        }
    }
    for source in affected {
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let old_soul_edges = live_soul_edges_for_source(&before, &source)?;
        let new_soul_edges = live_soul_edges_for_source(&after, &source)?;
        if old_soul_edges.is_empty() && new_soul_edges.is_empty() {
            continue;
        }
        if mutations.iter().any(|mutation| {
            matches!(
                mutation,
                StoreMutation::DeleteJson { namespace, key: deleted_key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && deleted_key == &key
            )
        }) {
            if !new_soul_edges.is_empty() {
                return Err(invalid("Soul keeps a source whose episode root is deleted"));
            }
            continue;
        }
        let planned_root = mutations.iter().position(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, key: put_key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && put_key == &key
            )
        });
        let (root_value, current_value) = if let Some(index) = planned_root {
            let StoreMutation::PutJson { value, .. } = &mutations[index] else {
                unreachable!()
            };
            (value.clone(), None)
        } else {
            let document = platform
                .read_json_docs_by_keys(
                    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                    std::slice::from_ref(&key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("Soul visual source lacks an existing episode root"))?;
            (document.value.clone(), Some(document.value))
        };
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_value)
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != source {
            return Err(invalid("Soul visual source root differs from episode"));
        }
        let mut edges = root
            .edges
            .into_iter()
            .filter(|edge| {
                !matches!(
                    edge.kind,
                    PerceptionSourceDependentKindV1::SoulRoot
                        | PerceptionSourceDependentKindV1::SoulRevision
                )
            })
            .collect::<Vec<_>>();
        edges.extend(new_soul_edges);
        let updated = PerceptionSourceDependentsRootV1::new(source.clone(), edges)?;
        let updated_value = bm_core::compact_runtime::json::to_value(updated)
            .map_err(|error| invalid(error.to_string()))?;
        if let Some(index) = planned_root {
            let StoreMutation::PutJson { value, .. } = &mut mutations[index] else {
                unreachable!()
            };
            *value = updated_value;
        } else if current_value.as_ref() != Some(&updated_value) {
            mutations.push(StoreMutation::PutJson {
                namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                key: key.clone(),
                value: updated_value,
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: "perception_source_dependents".into(),
                record_key: key.clone(),
            });
            crate::store_internal::transaction::merge_json_preconditions(
                preconditions,
                [StoreJsonPrecondition::Exact {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key,
                    value: current_value
                        .ok_or_else(|| invalid("Soul root CAS lacks a before-image"))?,
                }],
            )?;
        }
    }
    Ok(())
}
