use super::*;

impl StorePlatform {
    pub(super) fn validate_planned_recall_indexes(
        &self,
        batch: &StoreMutationBatch,
        preconditions: &[StoreJsonPrecondition],
        bound_aux: &BTreeSet<String>,
    ) -> Result<()> {
        // Validate the planned transition against the same before-images the engine will
        // compare under its write fence. A later writer can only cause a CAS conflict.
        let expected_json: BTreeMap<_, _> = preconditions
            .iter()
            .filter_map(StoreJsonPrecondition::document_read)
            .collect();
        validate_recall_index_mutation_closure(
            batch,
            bound_aux,
            |namespace, key| match expected_json.get(&(namespace, key)) {
                Some(value) => Ok(value.cloned()),
                None => self.engine.get_json_value(namespace, key),
            },
            |namespace, key| self.engine.get_blob(namespace, key),
        )
    }

    #[inline(never)]
    pub(super) fn append_recall_owner_scope_binding_closure(
        &self,
        batch: &mut StoreMutationBatch,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let mut plans = Vec::new();
        let mut seen = BTreeSet::new();
        for mutation in &batch.mutations {
            let plan = match mutation {
                StoreMutation::PutJson {
                    namespace,
                    key,
                    value,
                    ..
                } if recall_index_namespace_for_json_owner(namespace).is_some() => {
                    if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        && value.pointer("/turn_phase/phase").and_then(|v| v.as_str())
                            == Some("open")
                    {
                        None
                    } else {
                        let digest =
                            RecallIndexAddress::json(namespace, key, 1, 0, value)?.content_sha256;
                        Some(("json", namespace.as_str(), key.as_str(), Some(digest)))
                    }
                }
                StoreMutation::DeleteJson { namespace, key, .. }
                    if recall_index_namespace_for_json_owner(namespace).is_some() =>
                {
                    if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        && self
                            .engine
                            .get_json_value(namespace, key)?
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
                StoreMutation::PutBlob {
                    namespace,
                    key,
                    value,
                    ..
                } if recall_index_namespace_for_blob_owner(namespace).is_some() => {
                    let digest =
                        RecallIndexAddress::blob(namespace, key, 1, 0, value)?.content_sha256;
                    Some(("blob", namespace.as_str(), key.as_str(), Some(digest)))
                }
                StoreMutation::DeleteBlob { namespace, key, .. }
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
            let previous = self
                .engine
                .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?;
            preconditions.push(match previous.clone() {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                    key: binding_key.clone(),
                },
            });
            match content_digest {
                Some(content_digest) => {
                    if let Some(previous) = previous {
                        let previous = bm_core::compact_runtime::json::from_value::<
                            RecallOwnerScopeBinding,
                        >(previous)
                        .map_err(|error| {
                            Error::config(
                                "recall_owner_scope_binding",
                                format!("existing binding decode failed: {error}"),
                            )
                        })?;
                        previous.validate()?;
                        if previous.memory_space_id != batch.scope.memory_space_id
                            || previous.mounted_subject_id != batch.scope.subject_id
                        {
                            return Err(Error::config(
                                "recall_owner_scope_binding",
                                "recall owner is already bound to another exact subject scope",
                            ));
                        }
                    }
                    let binding = RecallOwnerScopeBinding::build(
                        &batch.scope.memory_space_id,
                        &batch.scope.subject_id,
                        &owner_kind,
                        &owner_namespace,
                        &owner_key,
                        &content_digest,
                    )?;
                    batch.mutations.push(StoreMutation::PutJson {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        key: binding_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(binding).map_err(
                            |error| Error::config("recall_owner_scope_binding", error.to_string()),
                        )?,
                        event_kind: MemoryStoreEventKind::MemoryMaintenance,
                        plane: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        record_key: binding_key,
                    });
                }
                None => {
                    let Some(previous) = previous else {
                        // An eviction can remove this binding after the plan was prepared.
                        // Distinguish a stale owner from a damaged binding on a still-current row.
                        if owner_kind == "json" {
                            let address = (owner_namespace.as_str(), owner_key.as_str());
                            if let Some((_, expected)) = preconditions
                                .iter()
                                .filter_map(StoreJsonPrecondition::document_read)
                                .find(|(candidate, _)| *candidate == address)
                            {
                                if self
                                    .engine
                                    .get_json_value(&owner_namespace, &owner_key)?
                                    .as_ref()
                                    != expected
                                {
                                    return Err(Error::conflict("memory_write_transaction_precondition_failed", format!("json precondition failed for {owner_namespace}/{owner_key}")));
                                }
                            }
                        }
                        return Err(Error::config(
                            "recall_owner_scope_binding",
                            "recall owner delete requires an existing exact scope binding",
                        ));
                    };
                    let previous = bm_core::compact_runtime::json::from_value::<
                        RecallOwnerScopeBinding,
                    >(previous)
                    .map_err(|error| {
                        Error::config(
                            "recall_owner_scope_binding",
                            format!("existing binding decode failed: {error}"),
                        )
                    })?;
                    previous.validate()?;
                    if previous.memory_space_id != batch.scope.memory_space_id
                        || previous.mounted_subject_id != batch.scope.subject_id
                    {
                        return Err(Error::config(
                            "recall_owner_scope_binding",
                            "recall owner delete scope differs from its exact binding",
                        ));
                    }
                    batch.mutations.push(StoreMutation::DeleteJson {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        key: binding_key.clone(),
                        event_kind: MemoryStoreEventKind::MemoryMaintenance,
                        plane: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                        record_key: binding_key,
                    });
                }
            }
        }
        Ok(())
    }
}
