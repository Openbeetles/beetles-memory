#![allow(unused_imports)]
use super::*;

mod long_term_root_delta;
pub(crate) use self::long_term_root_delta::long_term_head_transition_predecessors;

pub(super) fn validate_recall_index_mutation_closure(
    batch: &StoreMutationBatch,
    bound_aux: &BTreeSet<String>,
    read_before_json: impl Fn(&str, &str) -> Result<Option<serde_json::Value>>,
    read_before_blob: impl Fn(&str, &str) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    let mut mutated_conversations = BTreeSet::new();
    for mutation in &batch.mutations {
        if let StoreMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        {
            if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                let header: bm_core::memory::TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
                        Error::config("recall_index_mutation_closure", error.to_string())
                    })?;
                if header.key.memory_space_id != batch.scope.memory_space_id
                    || header.mounted_subject_id != batch.scope.subject_id
                    || bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &header.key,
                        &header.mounted_subject_id,
                        &header.turn_id,
                    ) != *key
                {
                    return Err(Error::config(
                        "recall_index_mutation_closure",
                        "transcript owner differs from the transaction subject scope",
                    ));
                }
                if header.turn_phase.is_settled() {
                    mutated_conversations.insert((
                        header.key.channel_id.clone(),
                        header.key.conversation_id.clone(),
                    ));
                }
            }
        }
    }
    let conversation_is_covered = |channel: &str, conversation: &str| {
        (batch.scope.channel == channel
            && batch.scope.conversation_id.as_deref() == Some(conversation))
            || mutated_conversations.contains(&(channel.to_string(), conversation.to_string()))
    };
    let index_namespaces = [
        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
        ARCHIVE_RECALL_ADDRESS_NAMESPACE,
        CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE,
        ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE,
        TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE,
    ];
    let mut indexes = BTreeMap::<(String, String), Vec<RecallIndexAddress>>::new();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if index_namespaces.contains(&namespace.as_str()) => {
                if indexes.contains_key(&(namespace.clone(), key.clone())) {
                    return Err(Error::config(
                        "recall_index_mutation_closure",
                        format!("duplicate typed recall index mutation for {namespace}"),
                    ));
                }
                let entries = match namespace.as_str() {
                    CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                        let index = decode_typed_recall_index::<ConversationRecallManifest>(
                            key,
                            value.clone(),
                        )?;
                        if index.memory_space_id != batch.scope.memory_space_id
                            || index.mounted_subject_id != batch.scope.subject_id
                            || !conversation_is_covered(&index.channel_id, &index.conversation_id)
                        {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "conversation index scope differs from transaction scope",
                            ));
                        }
                        Vec::new()
                    }
                    CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE => {
                        let index = decode_typed_recall_index::<ConversationTranscriptPageIndex>(
                            key,
                            value.clone(),
                        )?;
                        if index.memory_space_id != batch.scope.memory_space_id
                            || index.mounted_subject_id != batch.scope.subject_id
                            || !conversation_is_covered(&index.channel_id, &index.conversation_id)
                        {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "conversation page scope differs from transaction scope",
                            ));
                        }
                        index.entries
                    }
                    CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE => {
                        let index = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                            key,
                            value.clone(),
                        )?;
                        if index.memory_space_id != batch.scope.memory_space_id
                            || index.mounted_subject_id != batch.scope.subject_id
                            || (!conversation_is_covered(&index.channel_id, &index.conversation_id)
                                && !bound_aux.contains(key))
                        {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "conversation aux scope differs from transaction scope",
                            ));
                        }
                        index.entries
                    }
                    ARCHIVE_RECALL_ADDRESS_NAMESPACE => {
                        let index =
                            decode_typed_recall_index::<ArchiveRecallAddress>(key, value.clone())?;
                        if index.memory_space_id != batch.scope.memory_space_id
                            || index.mounted_subject_id != batch.scope.subject_id
                        {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "archive index scope differs from transaction scope",
                            ));
                        }
                        index.entries
                    }
                    CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
                        continuity_capsules::capsule_scope_index_entries(
                            batch,
                            key,
                            read_before_json(namespace, key)?,
                            Some(value),
                        )?
                    }
                    ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
                        let index = decode_typed_recall_index::<ActiveTaskRunByChatIndex>(
                            key,
                            value.clone(),
                        )?;
                        if index.memory_space_id != batch.scope.memory_space_id {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "task-run index memory space differs from transaction scope",
                            ));
                        }
                        index.entries
                    }
                    TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
                        let index = decode_typed_recall_index::<TaskLearningByChatIndex>(
                            key,
                            value.clone(),
                        )?;
                        if index.memory_space_id != batch.scope.memory_space_id {
                            return Err(Error::config(
                                "recall_index_mutation_closure",
                                "task-learning index memory space differs from transaction scope",
                            ));
                        }
                        index.entries
                    }
                    _ => unreachable!("guarded recall index namespace"),
                };
                indexes.insert((namespace.clone(), key.clone()), entries);
            }
            StoreMutation::DeleteJson { namespace, key, .. }
                if namespace == CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE =>
            {
                let entries = continuity_capsules::capsule_scope_index_entries(
                    batch,
                    key,
                    read_before_json(namespace, key)?,
                    None,
                )?;
                if indexes
                    .insert((namespace.clone(), key.clone()), entries)
                    .is_some()
                {
                    return Err(Error::config(
                        "recall_index_mutation_closure",
                        "duplicate capsule scope index mutation",
                    ));
                }
            }
            StoreMutation::DeleteJson { namespace, .. }
                if index_namespaces.contains(&namespace.as_str()) =>
            {
                return Err(Error::config(
                    "recall_index_mutation_closure",
                    "typed recall index roots must remain explicit when empty",
                ));
            }
            _ => {}
        }
    }

    let mut entries_by_index_owner: BTreeMap<
        (&str, RecallIndexAddressKind, &str, &str),
        Vec<(&str, &RecallIndexAddress)>,
    > = BTreeMap::new();
    for ((index_ns, root_key), entries) in &indexes {
        for entry in entries {
            entries_by_index_owner
                .entry((
                    index_ns.as_str(),
                    entry.kind,
                    entry.namespace.as_str(),
                    entry.key.as_str(),
                ))
                .or_default()
                .push((root_key.as_str(), entry));
        }
    }

    for mutation in &batch.mutations {
        let (
            owner_kind,
            owner_namespace,
            owner_key,
            expected_index,
            expected_root,
            expected_digest,
            must_exist,
            previous_root,
        ) = match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } => {
                let Some(expected_index) = recall_index_namespace_for_json_owner(namespace) else {
                    continue;
                };
                let Some((expected_root, must_exist, previous_root)) =
                    expected_json_owner_recall_roots(
                        batch,
                        namespace,
                        key,
                        Some(value),
                        read_before_json(namespace, key)?.as_ref(),
                    )?
                else {
                    continue;
                };
                let digest = RecallIndexAddress::json(namespace, key, 1, 0, value)?.content_sha256;
                (
                    RecallIndexAddressKind::Json,
                    namespace.as_str(),
                    key.as_str(),
                    expected_index,
                    expected_root,
                    Some(digest),
                    must_exist,
                    previous_root,
                )
            }
            StoreMutation::DeleteJson { namespace, key, .. } => {
                let Some(expected_index) = recall_index_namespace_for_json_owner(namespace) else {
                    continue;
                };
                let before = read_before_json(namespace, key)?;
                let Some((expected_root, must_exist, previous_root)) =
                    expected_json_owner_recall_roots(batch, namespace, key, None, before.as_ref())?
                else {
                    continue;
                };
                (
                    RecallIndexAddressKind::Json,
                    namespace.as_str(),
                    key.as_str(),
                    expected_index,
                    expected_root,
                    None,
                    must_exist,
                    previous_root,
                )
            }
            StoreMutation::PutBlob {
                namespace,
                key,
                value,
                ..
            } => {
                let Some(expected_index) = recall_index_namespace_for_blob_owner(namespace) else {
                    continue;
                };
                let digest = RecallIndexAddress::blob(namespace, key, 1, 0, value)?.content_sha256;
                let expected_root = expected_blob_owner_recall_root(batch, namespace, key)?;
                (
                    RecallIndexAddressKind::Blob,
                    namespace.as_str(),
                    key.as_str(),
                    expected_index,
                    expected_root,
                    Some(digest),
                    true,
                    None,
                )
            }
            StoreMutation::DeleteBlob { namespace, key, .. } => {
                let Some(expected_index) = recall_index_namespace_for_blob_owner(namespace) else {
                    continue;
                };
                let expected_root = expected_blob_owner_recall_root(batch, namespace, key)?;
                let previous_root = expected_root.clone();
                (
                    RecallIndexAddressKind::Blob,
                    namespace.as_str(),
                    key.as_str(),
                    expected_index,
                    expected_root,
                    None,
                    false,
                    Some(previous_root),
                )
            }
            StoreMutation::AppendEvent { .. } => continue,
        };
        if !indexes.contains_key(&(expected_index.to_string(), expected_root.clone())) {
            return Err(Error::config(
                "recall_index_mutation_closure",
                format!("owner mutation {owner_namespace}/{owner_key} lacks exact root {expected_index}/{expected_root}"),
            ));
        }
        let owner_bindings = entries_by_index_owner
            .get(&(expected_index, owner_kind, owner_namespace, owner_key))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let matches = owner_bindings
            .iter()
            .filter(|(root_key, _)| *root_key == expected_root.as_str())
            .map(|(_, entry)| *entry)
            .collect::<Vec<_>>();
        if must_exist {
            if matches.len() != 1
                || expected_digest
                    .as_ref()
                    .is_none_or(|digest| matches[0].content_sha256 != *digest)
            {
                return Err(Error::config(
                    "recall_index_mutation_closure",
                    format!("owner mutation {owner_namespace}/{owner_key} is not exactly bound"),
                ));
            }
        } else if !matches.is_empty() {
            return Err(Error::config(
                "recall_index_mutation_closure",
                format!("removed/inactive owner {owner_namespace}/{owner_key} remains indexed"),
            ));
        }
        if let Some(previous_root) = previous_root.filter(|root| root != &expected_root) {
            if !indexes.contains_key(&(expected_index.to_string(), previous_root.clone())) {
                return Err(Error::config(
                    "recall_index_mutation_closure",
                    format!("scope transfer for {owner_namespace}/{owner_key} omits old root {previous_root}"),
                ));
            }
            if owner_bindings
                .iter()
                .any(|(root_key, _)| *root_key == previous_root.as_str())
            {
                return Err(Error::config(
                    "recall_index_mutation_closure",
                    format!("scope transfer for {owner_namespace}/{owner_key} remains in old root"),
                ));
            }
        }
        let mut containing_roots = Vec::new();
        for (root_key, _) in owner_bindings {
            if containing_roots.last().copied() != Some(*root_key) {
                containing_roots.push(*root_key);
            }
        }
        if must_exist {
            if containing_roots != vec![expected_root.as_str()] {
                return Err(Error::config(
                    "recall_index_mutation_closure",
                    format!("owner {owner_namespace}/{owner_key} is bound to a wrong or duplicate typed root"),
                ));
            }
        } else if !containing_roots.is_empty() {
            return Err(Error::config(
                "recall_index_mutation_closure",
                format!(
                    "removed/inactive owner {owner_namespace}/{owner_key} remains in a typed root"
                ),
            ));
        }
    }
    let mut post_json_overrides: BTreeMap<(&str, &str), Option<&serde_json::Value>> =
        BTreeMap::new();
    let mut post_blob_overrides: BTreeMap<(&str, &str), Option<&[u8]>> = BTreeMap::new();
    for mutation in &batch.mutations {
        match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } => {
                post_json_overrides.insert((namespace.as_str(), key.as_str()), Some(value));
            }
            StoreMutation::DeleteJson { namespace, key, .. } => {
                post_json_overrides.insert((namespace.as_str(), key.as_str()), None);
            }
            StoreMutation::PutBlob {
                namespace,
                key,
                value,
                ..
            } => {
                post_blob_overrides
                    .insert((namespace.as_str(), key.as_str()), Some(value.as_slice()));
            }
            StoreMutation::DeleteBlob { namespace, key, .. } => {
                post_blob_overrides.insert((namespace.as_str(), key.as_str()), None);
            }
            StoreMutation::AppendEvent { .. } => {}
        }
    }
    let scope =
        StoreScopedProjectionScope::subject(&batch.scope.memory_space_id, &batch.scope.subject_id)?;
    for mutation in &batch.mutations {
        let StoreMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        else {
            continue;
        };
        if !index_namespaces.contains(&namespace.as_str()) {
            continue;
        }
        crate::store_internal::transaction::validate_typed_recall_manifest_closure(
            namespace,
            key,
            value,
            &scope,
            |owner_namespace, owner_key| match post_json_overrides
                .get(&(owner_namespace, owner_key))
            {
                Some(override_val) => Ok(override_val.cloned()),
                None => read_before_json(owner_namespace, owner_key),
            },
            |owner_namespace, owner_key| match post_blob_overrides
                .get(&(owner_namespace, owner_key))
            {
                Some(override_val) => Ok(override_val.map(|bytes| bytes.to_vec())),
                None => read_before_blob(owner_namespace, owner_key),
            },
        )?;
    }
    Ok(())
}

pub(super) fn expected_json_owner_recall_roots(
    batch: &StoreMutationBatch,
    namespace: &str,
    key: &str,
    next: Option<&serde_json::Value>,
    before: Option<&serde_json::Value>,
) -> Result<Option<(String, bool, Option<String>)>> {
    let root_for = |value: &serde_json::Value| -> Result<Option<(String, bool)>> {
        match namespace {
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
                let header = bm_core::compact_runtime::json::from_value_ref::<
                    bm_core::memory::TranscriptTurnHeader,
                >(&value)
                .map_err(|error| {
                    Error::config("recall_index_mutation_closure", error.to_string())
                })?;
                if header.turn_phase.is_open() {
                    return Ok(None);
                }
                Ok(Some((
                    ConversationTranscriptPageIndex::build(
                        1,
                        &header.key.memory_space_id,
                        &header.mounted_subject_id,
                        &header.key.channel_id,
                        &header.key.conversation_id,
                        &StorePlatform::conversation_page_id(
                            StorePlatform::conversation_page_for_sequence(header.turn_seq)?,
                        ),
                        std::iter::empty(),
                    )?
                    .physical_key,
                    true,
                )))
            }
            "conversation_transcript_attr" => {
                let attr =
                    bm_core::compact_runtime::json::from_value_ref::<TranscriptAttrEnvelope>(
                        &value,
                    )
                    .map_err(|error| {
                        Error::config("recall_index_mutation_closure", error.to_string())
                    })?;
                Ok(Some((
                    ConversationTranscriptAuxManifest::build(
                        1,
                        &attr.target.key.memory_space_id,
                        &batch.scope.subject_id,
                        &attr.target.key.channel_id,
                        &attr.target.key.conversation_id,
                        &attr.target.turn_id,
                        std::iter::empty(),
                    )?
                    .physical_key,
                    true,
                )))
            }
            "conversation_transcript_derived_ref" => {
                let derived =
                    bm_core::compact_runtime::json::from_value_ref::<DerivedMemoryRef>(&value)
                        .map_err(|error| {
                            Error::config("recall_index_mutation_closure", error.to_string())
                        })?;
                let subject_id = exact_derived_owner_subject(&derived)?;
                Ok(Some((
                    ConversationTranscriptAuxManifest::build(
                        1,
                        &derived.source.memory_space_id,
                        subject_id,
                        &derived.source.channel_id,
                        &derived.source.conversation_id,
                        &derived.source.turn_id,
                        std::iter::empty(),
                    )?
                    .physical_key,
                    true,
                )))
            }
            "continuity_capsule" => {
                let stored = StoredContinuityCapsule::decode(key, value)?;
                if stored.memory_space_id != batch.scope.memory_space_id
                    || stored.mounted_subject_id != batch.scope.subject_id
                {
                    return Err(Error::config(
                        "recall_index_mutation_closure",
                        "continuity capsule owner differs from transaction scope",
                    ));
                }
                Ok(Some((stored.scope_index_key()?, true)))
            }
            "task_run" => {
                let record =
                    bm_core::compact_runtime::json::from_value_ref::<TaskRunRecord>(&value)
                        .map_err(|error| {
                            Error::config("recall_index_mutation_closure", error.to_string())
                        })?;
                Ok(Some((
                    ActiveTaskRunByChatIndex::build(
                        1,
                        &batch.scope.memory_space_id,
                        &record.run.source_channel,
                        &record.run.source_chat_id,
                        std::iter::empty(),
                    )?
                    .physical_key,
                    record.run.status.is_active(),
                )))
            }
            "task_learning" => {
                let record =
                    bm_core::compact_runtime::json::from_value_ref::<TaskLearningRecord>(&value)
                        .map_err(|error| {
                            Error::config("recall_index_mutation_closure", error.to_string())
                        })?;
                Ok(Some((
                    TaskLearningByChatIndex::build(
                        1,
                        &batch.scope.memory_space_id,
                        &record.source_channel,
                        &record.source_chat_id,
                        std::iter::empty(),
                    )?
                    .physical_key,
                    true,
                )))
            }
            _ => Err(Error::config(
                "recall_index_mutation_closure",
                format!("unsupported indexed JSON owner {namespace}/{key}"),
            )),
        }
    };
    let next_root = next.map(root_for).transpose()?.flatten();
    let before_root = before
        .map(root_for)
        .transpose()?
        .flatten()
        .map(|(root, _)| root);
    match next {
        Some(_) => match next_root {
            Some((root, must_exist)) => Ok(Some((root, must_exist, before_root))),
            None => {
                if before_root.is_some() {
                    return Err(Error::config(
                        "recall_index_mutation_closure",
                        "settled turn cannot transition back to open",
                    ));
                }
                Ok(None)
            }
        },
        None => match before_root {
            Some(root) => Ok(Some((root.clone(), false, Some(root)))),
            None if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && before.is_some() => {
                Ok(None)
            }
            None => Err(Error::config(
                "recall_index_mutation_closure",
                format!("delete owner {namespace}/{key} has no typed before-image"),
            )),
        },
    }
}

pub(super) fn expected_blob_owner_recall_root(
    batch: &StoreMutationBatch,
    namespace: &str,
    key: &str,
) -> Result<String> {
    match namespace {
        "daily" | "memory" => Ok(ArchiveRecallAddress::key(
            &batch.scope.memory_space_id,
            &batch.scope.subject_id,
            RecallIndexAddressKind::Blob,
            namespace,
            key,
        )?),
        _ => Err(Error::config(
            "recall_index_mutation_closure",
            format!("unsupported indexed blob owner {namespace}"),
        )),
    }
}

pub(super) fn recall_index_namespace_for_json_owner(namespace: &str) -> Option<&'static str> {
    match namespace {
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => Some(CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE),
        "conversation_transcript_attr" | "conversation_transcript_derived_ref" => {
            Some(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE)
        }
        "continuity_capsule" => Some(CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE),
        "task_run" => Some(ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE),
        "task_learning" => Some(TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE),
        _ => None,
    }
}

pub(super) fn recall_index_namespace_for_blob_owner(namespace: &str) -> Option<&'static str> {
    match namespace {
        "daily" | "memory" => Some(ARCHIVE_RECALL_ADDRESS_NAMESPACE),
        _ => None,
    }
}

pub(super) fn validate_evidence_effect_address_closure(
    batch: &StoreMutationBatch,
    preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    let mut actual_addresses = BTreeSet::new();
    let mut expected_addresses = BTreeSet::new();
    let mut owner_ids = BTreeSet::new();

    for mutation in &batch.mutations {
        let (namespace, key) = match mutation {
            StoreMutation::PutJson { namespace, key, .. }
            | StoreMutation::DeleteJson { namespace, key, .. }
                if matches!(
                    namespace.as_str(),
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
                        | GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
                        | GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                ) =>
            {
                (namespace, key)
            }
            _ => continue,
        };
        if !actual_addresses.insert((namespace.clone(), key.clone())) {
            return Err(Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                format!("duplicate evidence mutation effect address {namespace}/{key}"),
            ));
        }

        if namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
            continue;
        }
        let document = evidence_owner_document_for_mutation(mutation, preconditions)?;
        validate_governed_evidence_document(&document).map_err(|error| {
            Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                format!("invalid evidence owner mutation: {error:?}"),
            )
        })?;
        if document.memory_space_id != batch.scope.memory_space_id
            || document.mounted_subject_id != batch.scope.subject_id
        {
            return Err(Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                "evidence owner mutation scope does not match transaction scope",
            ));
        }
        let (mutation_key, plane, record_key) = match mutation {
            StoreMutation::PutJson {
                key,
                plane,
                record_key,
                ..
            }
            | StoreMutation::DeleteJson {
                key,
                plane,
                record_key,
                ..
            } => (key, plane, record_key),
            _ => unreachable!("evidence owner closure only accepts JSON mutations"),
        };
        let owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            document.document_id.clone(),
        );
        if plane != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
            || record_key != &document.physical_key
            || mutation_key != &document.physical_key
            || !owner_ids.insert(document.document_id.clone())
        {
            return Err(Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                "evidence owner mutation metadata or logical identity is not exact",
            ));
        }

        let owner_key = scoped_governed_evidence_document_key(
            &batch.scope.memory_space_id,
            &document.document_id,
        )?;
        expected_addresses.insert((GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(), owner_key));
        let source_ref_key = governed_evidence_source_ref_from_document(&document)?.physical_key;
        expected_addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            source_ref_key,
        ));
        if matches!(mutation, StoreMutation::PutJson { .. }) {
            if let Some(before_document) = evidence_owner_before_document_for_scope(
                &document.physical_key,
                &batch.scope.memory_space_id,
                &batch.scope.subject_id,
                &owner_ref,
                preconditions,
            )? {
                let before_source_ref_key =
                    governed_evidence_source_ref_from_document(&before_document)?.physical_key;
                expected_addresses.insert((
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    before_source_ref_key,
                ));
            }
        }
    }

    if !owner_ids.is_empty() {
        expected_addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            governed_evidence_source_claim_manifest_key(
                &batch.scope.memory_space_id,
                &batch.scope.subject_id,
            )?,
        ));
    }

    if actual_addresses == expected_addresses {
        return Ok(());
    }
    let missing = expected_addresses
        .difference(&actual_addresses)
        .map(|(namespace, key)| format!("{namespace}/{key}"))
        .collect::<Vec<_>>();
    let extra = actual_addresses
        .difference(&expected_addresses)
        .map(|(namespace, key)| format!("{namespace}/{key}"))
        .collect::<Vec<_>>();
    Err(Error::config(
        "memory_write_transaction_evidence_source_ref_closure_invalid",
        format!(
            "evidence mutation effect address closure drift: missing [{}], extra [{}]",
            missing.join(","),
            extra.join(",")
        ),
    ))
}

pub(super) fn evidence_owner_before_document_for_scope(
    physical_key: &str,
    memory_space_id: &str,
    mounted_subject_id: &str,
    owner_ref: &GovernedMemoryOwnerRef,
    preconditions: &[StoreJsonPrecondition],
) -> Result<Option<GovernedEvidenceDocument>> {
    for precondition in preconditions {
        let StoreJsonPrecondition::Exact {
            namespace,
            key,
            value,
        } = precondition
        else {
            continue;
        };
        if namespace != GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE || key != physical_key {
            continue;
        }
        let document =
            bm_core::compact_runtime::json::from_value_ref::<GovernedEvidenceDocument>(&value)
                .map_err(|error| {
                    Error::config(
                        "memory_write_transaction_evidence_source_ref_closure_invalid",
                        format!("invalid evidence owner precondition: {error}"),
                    )
                })?;
        validate_governed_evidence_document(&document).map_err(|error| {
            Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                format!("invalid evidence owner precondition: {error:?}"),
            )
        })?;
        let precondition_owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            document.document_id.clone(),
        );
        if document.physical_key != *physical_key
            || document.memory_space_id != memory_space_id
            || document.mounted_subject_id != mounted_subject_id
            || precondition_owner_ref != *owner_ref
        {
            return Err(Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                "evidence owner precondition does not match canonical typed owner scope",
            ));
        }
        return Ok(Some(document));
    }
    Ok(None)
}

pub(super) fn evidence_owner_document_for_mutation(
    mutation: &StoreMutation,
    preconditions: &[StoreJsonPrecondition],
) -> Result<GovernedEvidenceDocument> {
    let value = match mutation {
        StoreMutation::PutJson { value, .. } => value,
        StoreMutation::DeleteJson { namespace, key, .. } => preconditions
            .iter()
            .find_map(|precondition| match precondition {
                StoreJsonPrecondition::Exact {
                    namespace: expected_namespace,
                    key: expected_key,
                    value,
                } if expected_namespace == namespace && expected_key == key => Some(value),
                _ => None,
            })
            .ok_or_else(|| {
                Error::config(
                    "memory_write_transaction_evidence_source_ref_closure_invalid",
                    "evidence owner delete requires an exact typed precondition",
                )
            })?,
        _ => {
            return Err(Error::config(
                "memory_write_transaction_evidence_source_ref_closure_invalid",
                "evidence owner closure requires a JSON mutation",
            ));
        }
    };
    bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
        Error::config(
            "memory_write_transaction_evidence_source_ref_closure_invalid",
            format!("invalid evidence owner document: {error}"),
        )
    })
}

pub(super) fn validate_evidence_lifecycle_closure(batch: &StoreMutationBatch) -> Result<()> {
    let owner_mutated = batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
        )
    });
    if !owner_mutated {
        return Ok(());
    }

    let lifecycle_events = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::AppendEvent { event } => Some(event),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [event] = lifecycle_events.as_slice() else {
        return Err(Error::config(
            "memory_write_transaction_evidence_lifecycle_closure_invalid",
            "evidence owner mutation requires exactly one lifecycle AppendEvent",
        ));
    };

    let expected_operation = RuntimeLifecycleOperation::Maintain.as_str();
    let expected_effect = RuntimeLifecycleEffect::RunMaintenance.as_str();
    let expected_trigger = RuntimeLifecycleTrigger::SdkCall.as_str();
    let exact_binding = event.kind == MemoryStoreEventKind::RuntimeLifecycle
        && event.kind_name == MemoryStoreEventKind::RuntimeLifecycle.as_str()
        && event.plane == "runtime_lifecycle"
        && event.record_key == expected_operation
        && event.scope == StoreEventScope::system(expected_operation)
        && event.payload.get("runtime_operation").map(String::as_str) == Some(expected_operation)
        && event.payload.get("operation").map(String::as_str) == Some(batch.operation.as_str())
        && event.payload.get("transaction_id").map(String::as_str)
            == Some(batch.transaction_id.as_str())
        && event.payload.get("effect").map(String::as_str) == Some(expected_effect)
        && event.payload.get("trigger").map(String::as_str) == Some(expected_trigger)
        && !event.event_id.trim().is_empty()
        && !event.content_hash.trim().is_empty();
    if exact_binding {
        Ok(())
    } else {
        Err(Error::config(
            "memory_write_transaction_evidence_lifecycle_closure_invalid",
            "evidence owner lifecycle AppendEvent is not exactly bound to the transaction",
        ))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GovernedTransactionPostImageLimits {
    pub(crate) long_term_retention: Option<usize>,
    pub(crate) runtime_skill_owners: Option<usize>,
    pub(crate) agent_tool_experience:
        Option<crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget>,
}

pub(crate) fn validate_governed_transaction_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: &crate::store_internal::transaction::DecodedTxImage<'_>,
    graph_repair_authorized: bool,
    limits: GovernedTransactionPostImageLimits,
    operation_capacity: StoreCapacityBudget,
) -> Result<()> {
    if batch_mutates_namespace(batch, POST_TURN_GOVERNANCE_JOB_NAMESPACE)
        || batch_mutates_namespace(batch, POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE)
        || batch_mutates_namespace(batch, POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE)
        || batch_mutates_namespace(batch, POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE)
    {
        validate_post_turn_governance_transaction_closure(&before.json, &after.json)?;
    }
    validate_confirmation_evidence_post_image(batch, tx_image)?;
    validate_long_term_factual_clock_post_image(batch, before, after, Some(tx_image))?;
    validate_evidence_source_ref_post_image(
        batch,
        before,
        after,
        operation_capacity.kv_max_entries,
    )?;
    validate_long_term_version_root_post_image_in_tx(
        batch,
        before,
        after,
        Some(tx_image),
        limits.long_term_retention,
    )?;
    validate_runtime_skill_owner_post_image(batch, before, after, limits.runtime_skill_owners)?;
    crate::store_internal::perception::validate_perception_transaction_post_image(
        batch, before, after,
    )?;
    crate::store_internal::agent_tool_experience::validate_agent_tool_experience_transaction_post_image(
        batch,
        before,
        after,
        limits.agent_tool_experience,
    )?;
    if batch_mutates_namespace(batch, PROCEDURAL_FEEDBACK_JOB_NAMESPACE)
        || batch_mutates_namespace(
            batch,
            super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
        )
        || batch_mutates_namespace(batch, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE)
        || batch_mutates_namespace(batch, PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
        || batch_mutates_namespace(batch, super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE)
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        )
        || batch_mutates_namespace(
            batch,
            crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        )
    {
        crate::store_internal::procedural_feedback::validate_procedural_feedback_store_image(
            after,
            "procedural_feedback_store_post_image",
        )?;
    }
    crate::store_internal::subject_soul::validate_subject_soul_transaction_post_image(
        batch,
        before,
        after,
        operation_capacity,
    )?;
    validate_facet_post_image_in_tx(batch, before, after, Some(tx_image))?;
    validate_graph_post_image_in_tx(
        batch,
        before,
        after,
        graph_repair_authorized,
        Some(tx_image),
    )?;
    validate_control_post_image(batch, before, after, Some(tx_image))
}

pub(super) fn validate_confirmation_evidence_post_image(
    batch: &StoreMutationBatch,
    tx_image: &crate::store_internal::transaction::DecodedTxImage<'_>,
) -> Result<()> {
    let material_namespace = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    if !batch_mutates_namespace(batch, material_namespace) {
        return Ok(());
    }
    let materials = batch_json_keys(batch, material_namespace)
        .into_iter()
        .map(|key| {
            tx_image.after_doc::<LongTermMemoryVersionMaterial>(material_namespace, &key, |error| {
                Error::config(
                    "memory_write_transaction_post_image_decode_failed",
                    format!("{material_namespace}/{key}: {error}"),
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let revisions = batch_json_keys(batch, LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .into_iter()
        .map(|key| {
            tx_image.after_doc::<LongTermMemoryControlRevision>(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &key,
                |error| {
                    Error::config(
                        "memory_write_transaction_post_image_decode_failed",
                        format!("{LONG_TERM_CONTROL_REVISION_NAMESPACE}/{key}: {error}"),
                    )
                },
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let mut revisions_by_successor: BTreeMap<
        &GovernedOwnerRevisionRef,
        Vec<&LongTermMemoryControlRevision>,
    > = BTreeMap::new();
    for revision in revisions.iter().filter_map(|doc| doc.as_deref()) {
        if let Some(successor) = revision.transition.successor.as_ref() {
            revisions_by_successor
                .entry(successor)
                .or_default()
                .push(revision);
        }
    }
    for material in materials.iter().filter_map(|doc| doc.as_deref()) {
        let Some(evidence) = material.governed_content.confirmation_evidence.as_ref() else {
            continue;
        };
        let exact_correction = revisions_by_successor
            .get(&evidence.correction.successor)
            .map(|list| {
                list.iter()
                    .filter(|revision| {
                        let correction = &evidence.correction;
                        revision.operation == bm_core::memory::LongTermControlOperation::Correct
                            && revision.memory_space_id == correction.memory_space_id
                            && revision.actor_subject_id.as_deref()
                                == Some(correction.actor_subject_id.as_str())
                            && revision.transition.predecessor == correction.predecessor
                            && revision.created_at == evidence.confirmed_at
                            && revision.revision_id == correction.control_revision_id
                            && revision.successor_material_digest.as_deref()
                                == Some(material.content_digest.as_str())
                    })
                    .count()
                    == 1
            })
            .unwrap_or(false);
        let material_ref = material.owner_revision_ref();
        let carried_by_non_correction_control = revisions_by_successor
            .get(&material_ref)
            .is_some_and(|list| {
                list.iter().any(|revision| {
                    let correction = &evidence.correction;
                    revision.operation != bm_core::memory::LongTermControlOperation::Correct
                        && revision.successor_material_digest.as_deref()
                            == Some(material.content_digest.as_str())
                        && correction.successor.owner_ref
                            == revision.transition.predecessor.owner_ref
                        && correction.successor.owner_revision
                            <= revision.transition.predecessor.owner_revision
                })
            });
        if !exact_correction && !carried_by_non_correction_control {
            return Err(Error::config(
                "memory_write_transaction_confirmation_evidence_invalid",
                "confirmation evidence must be carried unchanged or bound to one same-batch Correct revision",
            ));
        }
    }
    Ok(())
}

pub(super) fn batch_withdraws_transcript_sources(batch: &StoreMutationBatch) -> bool {
    batch.mutations.iter().any(|mutation| {
        matches!(mutation,
        StoreMutation::PutJson { namespace, value, .. } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            && withdrawal::withdraws_source(value))
    })
}

pub(crate) fn long_term_source_dependency_addresses(
    namespace: &str,
    value: &serde_json::Value,
    withdrawal: &mut withdrawal::Withdrawal<'_>,
) -> Result<Vec<(String, String)>> {
    Ok(long_term_source_dependency_addresses_with_decoded(namespace, value, withdrawal)?.0)
}

#[allow(clippy::type_complexity)]
pub(crate) fn long_term_source_dependency_addresses_with_decoded(
    namespace: &str,
    value: &serde_json::Value,
    withdrawal: &mut withdrawal::Withdrawal<'_>,
) -> Result<(
    Vec<(String, String)>,
    Option<LongTermMemoryHeadManifest>,
    Option<LongTermMemoryVersionScopeManifest>,
)> {
    let mut reads = Vec::new();
    let mut decoded_head = None;
    let mut decoded_scope = None;
    match namespace {
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let header: bm_core::memory::TranscriptTurnHeader =
                decode_transaction_dependency(value, "source")?;
            if header.turn_phase.is_settled()
                && header.redaction_state != TranscriptRedactionState::RawAvailable
            {
                reads.push((
                    crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    long_term_version_scope_manifest_key(
                        &header.key.memory_space_id,
                        &header.key.memory_space_id,
                    )?,
                ));
            }
        }
        namespace
            if graph_facet_post_image::append_thick_long_term_source_dependencies(
                namespace,
                value,
                withdrawal.is_transcript_withdrawal(),
                &mut reads,
            )? => {}
        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
            let material: LongTermMemoryVersionMaterial =
                decode_transaction_dependency(value, "long-term material")?;
            for source in material.governed_content.perception_sources {
                use crate::store_internal::perception::{
                    perception_episode_storage_key, PERCEPTION_EPISODE_NAMESPACE,
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                };
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                reads.push((PERCEPTION_EPISODE_NAMESPACE.into(), key.clone()));
                reads.push((PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key));
            }
            for source in material.governed_content.transcript_sources {
                let subject = source.subject_id.as_deref().ok_or_else(|| {
                    Error::config("long_term_source_closure", "source lacks subject")
                })?;
                let key = ConversationKey::new(
                    &source.memory_space_id,
                    &source.channel_id,
                    &source.conversation_id,
                )?;
                let source_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                    &key,
                    subject,
                    &source.turn_id,
                );
                withdrawal.observe(&material.owner_ref, &source_key);
                reads.push((
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    source_key,
                ));
            }
        }
        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
            let head: LongTermMemoryHeadManifest =
                decode_transaction_dependency(value, "long-term head")?;
            reads.push((
                crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                long_term_version_scope_manifest_key(
                    &head.memory_space_id,
                    &head.factual_owner_id,
                )?,
            ));
            reads.push((
                MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                scoped_memory_facet_owner_storage_key(
                    &head.memory_space_id,
                    &head.memory_space_id,
                    &head.owner_ref,
                )
                .map_err(|error| Error::config("long_term_source_closure", error.to_string()))?,
            ));
            // A pure withdrawal validates current facets and graph consumers.
            // A combined factual write still requires the complete version chain.
            for retained in &head.retained_revision_digests {
                if withdrawal.current_only()
                    && (head.terminal_transition_ref.is_some()
                        || retained.owner_revision != head.current_revision)
                {
                    continue;
                }
                reads.push((
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                    long_term_version_material_key(
                        &head.memory_space_id,
                        &head.factual_owner_id,
                        &head.owner_ref,
                        retained.owner_revision,
                    )?,
                ));
            }
            decoded_head = Some(head);
        }
        crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE => {
            let root: LongTermMemoryVersionScopeManifest =
                decode_transaction_dependency(value, "long-term scope")?;
            reads.push((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                memory_facet_manifest_key(&root.memory_space_id, &root.memory_space_id).map_err(
                    |error| Error::config("long_term_source_closure", error.to_string()),
                )?,
            ));
            if withdrawal.is_transcript_withdrawal() {
                reads.extend(root.head_bindings.iter().map(|binding| {
                    (
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                        binding.head_physical_key.clone(),
                    )
                }));
                if !withdrawal.current_only() {
                    reads.extend(root.transition_bindings.iter().map(|binding| {
                        (
                            LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                            binding.control_revision_physical_key.clone(),
                        )
                    }));
                }
            }
            decoded_scope = Some(root);
        }
        LONG_TERM_CONTROL_REVISION_NAMESPACE => {
            let revision: LongTermMemoryControlRevision =
                decode_transaction_dependency(value, "control revision")?;
            reads.push((
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                long_term_version_material_key(
                    &revision.memory_space_id,
                    &revision.factual_owner_id,
                    &revision.transition.predecessor.owner_ref,
                    revision.transition.predecessor.owner_revision,
                )?,
            ));
            if let Some(successor) = &revision.transition.successor {
                if successor.owner_ref != revision.transition.predecessor.owner_ref {
                    reads.push((
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                        long_term_version_head_key(
                            &revision.memory_space_id,
                            &revision.factual_owner_id,
                            &successor.owner_ref,
                        )?,
                    ));
                    reads.push((
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                        long_term_version_material_key(
                            &revision.memory_space_id,
                            &revision.factual_owner_id,
                            &successor.owner_ref,
                            successor.owner_revision,
                        )?,
                    ));
                }
            }
            if let bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                authoritative_sources,
            } = revision.basis
            {
                for source in authoritative_sources {
                    let subject = source.subject_id.as_deref().ok_or_else(|| {
                        Error::config("long_term_source_closure", "authority lacks subject")
                    })?;
                    let key = ConversationKey::new(
                        &source.memory_space_id,
                        &source.channel_id,
                        &source.conversation_id,
                    )?;
                    reads.push((
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        bm_core::memory::TranscriptTurnHeader::storage_key_for(
                            &key,
                            subject,
                            &source.turn_id,
                        ),
                    ));
                }
            }
        }
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
            let root: ControlPlaneScopeManifest =
                decode_transaction_dependency(value, "control scope")?;
            reads.extend(
                root.entries
                    .into_iter()
                    .filter(|entry| entry.namespace == LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)
                    .map(|entry| (entry.namespace, entry.key)),
            );
        }
        _ => {}
    }
    Ok((reads, decoded_head, decoded_scope))
}

pub(super) fn factual_source_from_image(
    image: &BackendTransactionState,
    source: &bm_core::memory::TranscriptEvidenceRef,
) -> Result<bm_core::memory::TranscriptTurnHeader> {
    let stage = "long_term_source_closure";
    let subject = source
        .subject_id
        .as_deref()
        .ok_or_else(|| Error::config(stage, "source lacks exact subject"))?;
    let key = ConversationKey::new(
        &source.memory_space_id,
        &source.channel_id,
        &source.conversation_id,
    )?;
    let header: bm_core::memory::TranscriptTurnHeader = image
        .json
        .get(&(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            bm_core::memory::TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id),
        ))
        .ok_or_else(|| Error::config(stage, "bound source is absent from transaction image"))
        .and_then(|value| decode_transaction_dependency(value, "source record"))?;
    if !header.turn_phase.is_settled()
        || header.key != key
        || header.mounted_subject_id != subject
        || header.turn_id != source.turn_id
    {
        return Err(Error::config(
            stage,
            "source identity does not match its physical address",
        ));
    }
    Ok(header)
}

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(in super::super) fn project_long_term_evidence_from_image(
    image: &BackendTransactionState,
    material: &LongTermMemoryVersionMaterial,
) -> Result<bm_core::memory::LongTermMemoryEntry> {
    let mut entry = material.to_current_projection()?;
    for source in entry.perception_sources.clone() {
        let key = crate::store_internal::perception::perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let address = (
            crate::store_internal::perception::PERCEPTION_EPISODE_NAMESPACE.to_string(),
            key.clone(),
        );
        let tombstone = (
            crate::store_internal::perception::PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(),
            key,
        );
        let valid = !image.json.contains_key(&tombstone)
            && image.json.get(&address).is_some_and(|value| {
                crate::store_internal::perception::decode_episode_source_identity(value)
                    .ok()
                    .map(|(r, _, _)| r)
                    .as_ref()
                    == Some(&source)
            });
        if !valid {
            entry = entry.redact_perception_derived();
            break;
        }
    }
    let mut available = BTreeSet::new();
    for source in &entry.transcript_sources {
        let turn = factual_source_from_image(image, source)?;
        if !turn
            .source_scope
            .as_deref()
            .is_some_and(|scope| scope.permits_fact_audience(&entry.subject_visibility))
        {
            return Err(Error::config_code(
                "long_term_source_closure",
                "transcript_audience_expansion",
            ));
        }
        if source.is_available_for_fact_header(&turn, entry.subject_visibility.private_scope()) {
            available.insert(source.display_citation());
        }
    }
    Ok(entry.project_transcript_evidence(|source| available.contains(&source.display_citation())))
}

pub(super) fn validate_long_term_factual_clock_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
) -> Result<()> {
    let stage = "long_term_factual_clock";
    let root_ns = crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let mut control_by_successor: BTreeMap<
        GovernedOwnerRevisionRef,
        LongTermMemoryControlRevision,
    > = BTreeMap::new();
    for mutation in &batch.mutations {
        if let StoreMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE {
                if let Ok(revision) = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryControlRevision,
                >(value)
                {
                    if let Some(successor) = revision.transition.successor.clone() {
                        control_by_successor.entry(successor).or_insert(revision);
                    }
                }
            }
        }
    }
    let mut after_roots_by_key: BTreeMap<String, LongTermMemoryVersionScopeManifest> =
        BTreeMap::new();
    let decode_before_root =
        |root_key: &str| -> Result<Option<LongTermMemoryVersionScopeManifest>> {
            if let Some(tx) = tx_image {
                return tx
                    .before_doc::<LongTermMemoryVersionScopeManifest>(root_ns, root_key, |e| {
                        Error::config(
                            "long_term_source_closure",
                            format!("invalid factual root: {e}"),
                        )
                    })
                    .map(|opt| opt.map(|rc| (*rc).clone()));
            }
            before
                .json
                .get(&(root_ns.to_string(), root_key.to_string()))
                .map(|value| decode_transaction_dependency(value, "factual root"))
                .transpose()
        };
    let decode_after_root = |root_key: &str| -> Result<LongTermMemoryVersionScopeManifest> {
        if let Some(tx) = tx_image {
            return tx
                .after_doc::<LongTermMemoryVersionScopeManifest>(root_ns, root_key, |e| {
                    Error::config(
                        "long_term_source_closure",
                        format!("invalid factual root: {e}"),
                    )
                })?
                .map(|rc| (*rc).clone())
                .ok_or_else(|| Error::config(stage, "material has no factual root"));
        }
        after
            .json
            .get(&(root_ns.to_string(), root_key.to_string()))
            .ok_or_else(|| Error::config(stage, "material has no factual root"))
            .and_then(|value| decode_transaction_dependency(value, "factual root"))
    };
    for mutation in &batch.mutations {
        let StoreMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        else {
            continue;
        };
        if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let next: bm_core::memory::TranscriptTurnHeader =
                decode_transaction_dependency(value, "transcript intake")?;
            if next.turn_phase.is_open() {
                continue;
            }
            let settled_old = before
                .json
                .get(&(namespace.clone(), key.clone()))
                .map(|old| {
                    decode_transaction_dependency::<bm_core::memory::TranscriptTurnHeader>(
                        old,
                        "transcript intake",
                    )
                })
                .transpose()?
                .filter(|old| old.turn_phase.is_settled());
            if let Some(old) = settled_old {
                if old.factual_admission_revision != next.factual_admission_revision {
                    return Err(Error::config(
                        stage,
                        "canonical source admission is immutable",
                    ));
                }
            } else {
                let root_key = long_term_version_scope_manifest_key(
                    &next.key.memory_space_id,
                    &next.key.memory_space_id,
                )?;
                let revision = decode_before_root(&root_key)?
                    .map(|root| root.manifest_revision)
                    .unwrap_or(0);
                if revision != next.factual_admission_revision {
                    return Err(Error::config(
                        stage,
                        "canonical intake differs from locked factual root",
                    ));
                }
            }
        }
        if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE
            && before.json.get(&(namespace.clone(), key.clone())) != Some(value)
        {
            let revision: LongTermMemoryControlRevision =
                decode_transaction_dependency(value, "control revision")?;
            if let bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                authoritative_sources,
            } = &revision.basis
            {
                let predecessor = &revision.transition.predecessor;
                let material_key = long_term_version_material_key(
                    &revision.memory_space_id,
                    &revision.factual_owner_id,
                    &predecessor.owner_ref,
                    predecessor.owner_revision,
                )?;
                let previous: LongTermMemoryVersionMaterial = before
                    .json
                    .get(&(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
                        material_key,
                    ))
                    .ok_or_else(|| {
                        Error::config(stage, "factual mutation has no exact predecessor")
                    })
                    .and_then(|value| decode_transaction_dependency(value, "predecessor"))?;
                let mut admission: Option<u64> = None;
                for source in authoritative_sources {
                    let record = factual_source_from_image(after, source)?;
                    if !source.is_available_in_header(&record) {
                        return Err(Error::config(
                            stage,
                            "factual transition source has been withdrawn",
                        ));
                    }
                    admission = Some(
                        admission.map_or(record.factual_admission_revision, |prior| {
                            prior.min(record.factual_admission_revision)
                        }),
                    );
                }
                let successor = revision
                    .transition
                    .successor
                    .as_ref()
                    .map(|reference| {
                        let key = long_term_version_material_key(
                            &revision.memory_space_id,
                            &revision.factual_owner_id,
                            &reference.owner_ref,
                            reference.owner_revision,
                        )?;
                        after
                            .json
                            .get(&(
                                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                                    .to_string(),
                                key,
                            ))
                            .ok_or_else(|| {
                                Error::config(stage, "factual transition successor is missing")
                            })
                            .and_then(|value| {
                                decode_transaction_dependency::<LongTermMemoryVersionMaterial>(
                                    value,
                                    "successor",
                                )
                            })
                    })
                    .transpose()?;
                let factual_change = successor.as_ref().is_none_or(|next| {
                    next.governed_content.content != previous.governed_content.content
                        || next.governed_content.kind != previous.governed_content.kind
                        || next.governed_content.topic != previous.governed_content.topic
                        || next.governed_content.provenance != previous.governed_content.provenance
                        || next.governed_content.correction_evidence
                            != previous.governed_content.correction_evidence
                        || next.governed_content.confirmation_evidence
                            != previous.governed_content.confirmation_evidence
                });
                if factual_change {
                    bm_core::memory::validate_long_term_factual_admission(
                        previous.governed_content.control_barrier_scope_revision,
                        admission,
                    )
                    .map_err(|reason| {
                        Error::config(stage, format!("factual transition rejected: {reason:?}"))
                    })?;
                }
            }
        }
        if namespace == root_ns {
            let next: LongTermMemoryVersionScopeManifest =
                decode_transaction_dependency(value, "factual root")?;
            let previous = decode_before_root(key)?
                .map(|root| root.manifest_revision)
                .unwrap_or(0);
            if previous.checked_add(1) != Some(next.manifest_revision) {
                return Err(Error::config(
                    stage,
                    "factual root must advance exactly once",
                ));
            }
        }
        if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let next: LongTermMemoryVersionMaterial =
                decode_transaction_dependency(value, "long-term material")?;
            // Immutable retained material is never reinterpreted as a new effect.
            if before.json.get(&(namespace.clone(), key.clone())) == Some(value) {
                continue;
            }
            let root_key = long_term_version_scope_manifest_key(
                &next.memory_space_id,
                &next.factual_owner_id,
            )?;
            let root = if let Some(cached) = after_roots_by_key.get(&root_key) {
                cached
            } else {
                let decoded = decode_after_root(&root_key)?;
                after_roots_by_key.entry(root_key).or_insert(decoded)
            };
            let control = control_by_successor.get(&next.owner_revision_ref());
            let predecessor = control.map(|revision| &revision.transition.predecessor);
            let previous_material = if let Some(reference) = predecessor {
                let key = long_term_version_material_key(
                    &next.memory_space_id,
                    &next.factual_owner_id,
                    &reference.owner_ref,
                    reference.owner_revision,
                )?;
                before
                    .json
                    .get(&(namespace.clone(), key))
                    .map(|value| {
                        decode_transaction_dependency::<LongTermMemoryVersionMaterial>(
                            value,
                            "predecessor material",
                        )
                    })
                    .transpose()?
            } else {
                None
            };
            let expected = if control.as_ref().is_some_and(|revision| {
                matches!(
                    revision.operation,
                    LongTermControlOperation::Correct | LongTermControlOperation::Supersede
                )
            }) {
                Some(root.manifest_revision)
            } else {
                previous_material
                    .as_ref()
                    .and_then(|old| old.governed_content.control_barrier_scope_revision)
            };
            if next.governed_content.control_barrier_scope_revision != expected {
                return Err(Error::config(
                    stage,
                    "control barrier differs from its exact transition",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn mutates_factual_versions(batch: &StoreMutationBatch) -> bool {
    let material_namespace = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let head_namespace = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let root_namespace = crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    batch_mutates_namespace(batch, material_namespace)
        || batch_mutates_namespace(batch, head_namespace)
        || batch_mutates_namespace(batch, root_namespace)
        || batch_mutates_namespace(batch, LONG_TERM_CONTROL_REVISION_NAMESPACE)
}

#[cfg(test)]
pub(super) fn validate_long_term_version_root_post_image(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    governed_long_term_retention_limit: Option<usize>,
) -> Result<()> {
    validate_long_term_version_root_post_image_in_tx(
        batch,
        before,
        after,
        None,
        governed_long_term_retention_limit,
    )
}

fn validate_long_term_version_root_post_image_in_tx(
    batch: &StoreMutationBatch,
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    tx_image: Option<&crate::store_internal::transaction::DecodedTxImage<'_>>,
    governed_long_term_retention_limit: Option<usize>,
) -> Result<()> {
    if !mutates_factual_versions(batch) {
        return Ok(());
    }
    let max_retained = governed_long_term_retention_limit
        .filter(|limit| *limit > 0)
        .ok_or_else(|| {
            Error::config(
                "memory_write_transaction_long_term_root_post_image_invalid",
                "typed long-term mutations require a positive request-pinned retention limit",
            )
        })?;
    let memory_space_id = batch.scope.memory_space_id.as_str();
    let factual_owner_id = memory_space_id;
    let stage = "memory_write_transaction_long_term_root_post_image_invalid";
    if batch_withdraws_transcript_sources(batch) {
        return validate_long_term_version_scope_image(
            after,
            memory_space_id,
            factual_owner_id,
            max_retained,
            stage,
        );
    }
    long_term_root_delta::validate_long_term_version_root_delta_post_image(
        batch,
        before,
        after,
        tx_image,
        memory_space_id,
        factual_owner_id,
        max_retained,
        stage,
    )
}

pub(super) fn validate_long_term_version_scope_image(
    state: &BackendTransactionState,
    memory_space_id: &str,
    factual_owner_id: &str,
    max_retained: usize,
    stage: &'static str,
) -> Result<()> {
    let material_namespace = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let head_namespace = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let root_namespace = crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let root_key = long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?;
    let root_value = state
        .json
        .get(&(root_namespace.to_string(), root_key.clone()))
        .ok_or_else(|| {
            Error::config(
                stage,
                "typed long-term owners require their exact scope root",
            )
        })?;
    let root =
        bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionScopeManifest>(
            &root_value,
        )
        .map_err(|error| {
            Error::config(
                stage,
                format!("long-term scope root decode failed: {error}"),
            )
        })?;
    if root.physical_key != root_key
        || root.memory_space_id != memory_space_id
        || root.factual_owner_id != factual_owner_id
    {
        return Err(Error::config(
            stage,
            "long-term root differs from the requested physical scope",
        ));
    }
    let heads = state
        .json
        .iter()
        .filter(|((namespace, _), _)| namespace == head_namespace)
        .map(|(_, value)| {
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryHeadManifest>(&value)
                .map_err(|error| {
                    Error::config(stage, format!("long-term head decode failed: {error}"))
                })
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|head| {
            head.memory_space_id == memory_space_id && head.factual_owner_id == factual_owner_id
        })
        .collect::<Vec<_>>();
    let materials = state
        .json
        .iter()
        .filter(|((namespace, _), _)| namespace == material_namespace)
        .map(|(_, value)| {
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>(&value)
                .map_err(|error| {
                    Error::config(stage, format!("long-term material decode failed: {error}"))
                })
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|material| {
            material.memory_space_id == memory_space_id
                && material.factual_owner_id == factual_owner_id
        })
        .collect::<Vec<_>>();
    if materials.iter().any(|material| {
        material
            .governed_content
            .control_barrier_scope_revision
            .is_some_and(|revision| revision == 0 || revision > root.manifest_revision)
    }) {
        return Err(Error::config(
            stage,
            "material control barrier exceeds its factual root",
        ));
    }
    let scoped_control_revisions = state
        .json
        .iter()
        .filter(|((namespace, _), _)| namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .map(|((_, physical_key), value)| {
            let revision = bm_core::compact_runtime::json::from_value_ref::<
                LongTermMemoryControlRevision,
            >(&value)
            .map_err(|error| {
                Error::config(
                    stage,
                    format!("long-term control revision decode failed: {error}"),
                )
            })?;
            Ok((physical_key.clone(), revision))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|(_, revision)| {
            revision.memory_space_id == memory_space_id
                && revision.factual_owner_id == factual_owner_id
        })
        .collect::<Vec<_>>();
    let purged_owner_refs = scoped_control_revisions
        .iter()
        .filter(|(_, revision)| {
            matches!(
                revision.transition.termination,
                GovernedOwnerTermination::Deleted | GovernedOwnerTermination::Forgotten
            )
        })
        .map(|(_, revision)| revision.transition.predecessor.owner_ref.clone())
        .collect_btree_set();
    let required_control_keys = scoped_control_revisions
        .iter()
        .filter(|(_, revision)| {
            !purged_owner_refs.contains(&revision.transition.predecessor.owner_ref)
        })
        .map(|(physical_key, _)| physical_key.clone())
        .collect_btree_set();
    let root_control_keys = root
        .transition_bindings
        .iter()
        .map(|binding| binding.control_revision_physical_key.clone())
        .collect_btree_set();
    if required_control_keys != root_control_keys {
        return Err(Error::config(
            stage,
            "long-term version root and bind-required control revisions differ",
        ));
    }
    let mut transitions = Vec::new();
    for binding in &root.transition_bindings {
        let value = state
            .json
            .get(&(
                LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                binding.control_revision_physical_key.clone(),
            ))
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "long-term transition binding is missing its control revision",
                )
            })?;
        let revision =
            bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryControlRevision>(&value)
                .map_err(|error| {
                    Error::config(
                        stage,
                        format!("long-term control revision decode failed: {error}"),
                    )
                })?;
        if revision.validate_contract().is_err()
            || revision.transition.predecessor != binding.predecessor
            || revision.content_digest != binding.control_revision_content_digest
        {
            return Err(Error::config(
                stage,
                "long-term transition control binding digest or predecessor drift",
            ));
        }
        transitions.push(revision.transition);
    }
    let validation = root.validate_exact(
        &heads,
        &materials,
        &transitions,
        &root.transition_bindings,
        max_retained,
    );
    if validation.accepted {
        Ok(())
    } else {
        let rebuilt = LongTermMemoryVersionScopeManifest::build(
            memory_space_id,
            factual_owner_id,
            root.manifest_revision,
            &heads,
            &materials,
            &transitions,
            &root.transition_bindings,
            max_retained,
        );
        Err(Error::config(
            stage,
            format!(
                "long-term root exact closure rejected: {:?}; observed=({},{},{},{}); rebuilt={:?}",
                validation.failures,
                root.head_count,
                root.material_count,
                root.transition_count,
                root.closure_digest,
                rebuilt.as_ref().map(|manifest| (
                    manifest.head_count,
                    manifest.material_count,
                    manifest.transition_count,
                    manifest.closure_digest.as_str(),
                ))
            ),
        ))
    }
}

pub(super) fn validate_long_term_version_store_image(
    state: &BackendTransactionState,
    max_retained: usize,
    stage: &'static str,
) -> Result<()> {
    if max_retained == 0 {
        return Err(Error::config(
            stage,
            "long-term footprint validation requires a positive pinned retention limit",
        ));
    }
    let material_namespace = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let head_namespace = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let root_namespace = crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let mut scopes = BTreeSet::new();
    for ((namespace, _), value) in &state.json {
        match namespace.as_str() {
            namespace if namespace == material_namespace => {
                let material = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryVersionMaterial,
                >(&value)
                .map_err(|error| Error::config(stage, error.to_string()))?;
                scopes.insert((material.memory_space_id, material.factual_owner_id));
            }
            namespace if namespace == head_namespace => {
                let head = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryHeadManifest,
                >(&value)
                .map_err(|error| Error::config(stage, error.to_string()))?;
                scopes.insert((head.memory_space_id, head.factual_owner_id));
            }
            namespace if namespace == root_namespace => {
                let root = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryVersionScopeManifest,
                >(&value)
                .map_err(|error| Error::config(stage, error.to_string()))?;
                scopes.insert((root.memory_space_id, root.factual_owner_id));
            }
            namespace if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let revision = bm_core::compact_runtime::json::from_value_ref::<
                    LongTermMemoryControlRevision,
                >(&value)
                .map_err(|error| Error::config(stage, error.to_string()))?;
                if !matches!(
                    revision.transition.termination,
                    GovernedOwnerTermination::Deleted | GovernedOwnerTermination::Forgotten
                ) {
                    scopes.insert((revision.memory_space_id, revision.factual_owner_id));
                }
            }
            _ => {}
        }
    }
    for (memory_space_id, factual_owner_id) in scopes {
        validate_long_term_version_scope_image(
            state,
            &memory_space_id,
            &factual_owner_id,
            max_retained,
            stage,
        )?;
    }
    Ok(())
}

pub(crate) fn validate_runtime_skill_owner_transitions(
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    changed: &BTreeSet<(String, String)>,
) -> Result<()> {
    for address in changed.iter().filter(|(namespace, _)| {
        namespace == crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE
    }) {
        if let (Some(old), Some(new)) = (before.json.get(address), after.json.get(address)) {
            if old == new {
                continue;
            }
            let decode = |value: &serde_json::Value| {
                bm_core::compact_runtime::json::from_value_ref::<RuntimeSkillOwnerRecord>(&value)
                    .map_err(|_| {
                        Error::config(
                            "memory_write_transaction_runtime_skill_post_image_invalid",
                            "invalid runtime skill transition image",
                        )
                    })
            };
            decode(old)?.validate_successor(&decode(new)?)?;
        }
    }
    Ok(())
}
