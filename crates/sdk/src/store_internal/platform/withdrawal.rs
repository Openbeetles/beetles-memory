//! Discover consumers from authenticated manifest declarations, never from
//! the mere presence of a secondary index. A missing physical index must
//! still cause the matching graph's post-image validation to fail.
use super::*;

type Page<'a> = dyn FnMut(&str, &str, &str, usize) -> Result<Vec<String>> + 'a;

fn visit_keys(
    page: &mut Page<'_>,
    ns: &str,
    prefix: &str,
    mut visit: impl FnMut(String) -> Result<()>,
) -> Result<()> {
    let mut after = String::new();
    loop {
        let keys = page(ns, prefix, &after, 64)?;
        let Some(last) = keys.last() else {
            return Ok(());
        };
        after.clone_from(last);
        for key in keys {
            visit(key)?;
        }
    }
}

fn affected_manifest(
    space: &str,
    candidates: &[String],
    key: &str,
    value: serde_json::Value,
) -> Result<Option<MemoryGraphScopeManifest>> {
    let manifest: MemoryGraphScopeManifest = bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config("graph_withdrawal", e.to_string()))?;
    if memory_graph_scope_manifest_key(&manifest.memory_space_id, &manifest.mounted_subject_id)
        != key
        || !validate_memory_graph_scope_manifest(&manifest).verified
    {
        return Err(Error::config_code("graph_withdrawal", "invalid_manifest"));
    }
    if manifest.memory_space_id != space {
        return Ok(None);
    }
    let declared = manifest
        .recall_indexes
        .iter()
        .map(|d| d.storage_key.as_str())
        .collect::<BTreeSet<_>>();
    let matches = candidates.iter().any(|id| {
        declared.contains(
            memory_graph_recall_index_key(space, &manifest.mounted_subject_id, id).as_str(),
        )
    });
    Ok(matches.then_some(manifest))
}

impl StorePlatform {
    /// Build only the requested reverse links. The pinned scope enumerates every
    /// head, including those without facets. Fence even a negative result.
    pub(crate) fn withdrawal_facts(
        &self,
        space: &str,
        turns: &BTreeSet<String>,
        purged: &BTreeSet<String>,
        limit: usize,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        use crate::store_internal::{
            LONG_TERM_HEAD_MANIFEST_NAMESPACE as HEAD,
            LONG_TERM_VERSION_MATERIAL_NAMESPACE as BODY,
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE as ROOT,
        };
        let mut session = self.engine.open_immutable_read_session(self.capacity)?;
        session.begin_catalog_scan()?;
        let key = long_term_version_scope_manifest_key(space, space)?;
        let raw = session
            .read_json_known_keys(&[(ROOT.to_owned(), key.clone())])?
            .pop()
            .ok_or_else(|| Error::config_code("long_term_storage_scope", "missing_read"))?
            .value;
        let root = raw
            .as_ref()
            .map(LongTermMemoryVersionScopeManifest::deserialize)
            .transpose()
            .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
        push_exact_json_precondition(preconditions, ROOT, &key, raw)?;
        let Some(root) = root else {
            return Ok(Vec::new());
        };
        crate::store_internal::recall_read::validate_long_term_scope_root_shape(
            &root, &key, space, space,
        )?;
        session.checkpoint_catalog_batch()?;
        let mut matches = Vec::new();
        for binding in root.head_bindings {
            let mut load = |ns: &str, key: String| {
                session
                    .read_json_known_keys(&[(ns.to_owned(), key)])?
                    .pop()
                    .and_then(|read| read.value)
                    .ok_or_else(|| {
                        Error::config_code("long_term_storage_scope", "missing_dependency")
                    })
            };
            let head = bm_core::compact_runtime::json::from_value::<LongTermMemoryHeadManifest>(
                load(HEAD, binding.head_physical_key.clone())?,
            )
            .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
            if head.memory_space_id != space
                || head.factual_owner_id != space
                || LongTermMemoryVersionHeadBinding::from_head(&head)? != binding
            {
                return Err(Error::config_code(
                    "long_term_storage_scope",
                    "invalid_binding",
                ));
            }
            if head.terminal_transition_ref.is_none() && !purged.contains(&head.owner_ref.owner_id)
            {
                let key = long_term_version_material_key(
                    space,
                    space,
                    &head.owner_ref,
                    head.current_revision,
                )?;
                let material = bm_core::compact_runtime::json::from_value::<
                    LongTermMemoryVersionMaterial,
                >(load(BODY, key)?)
                .map_err(|e| Error::config("long_term_storage_scope", e.to_string()))?;
                let entry = ScopedLongTermMemoryStore::verified_projection(&head, material)?;
                for source in &entry.transcript_sources {
                    let subject = source.subject_id.as_deref().ok_or_else(|| {
                        Error::config_code("long_term_source_closure", "missing_subject")
                    })?;
                    let conversation = ConversationKey::new(
                        &source.memory_space_id,
                        &source.channel_id,
                        &source.conversation_id,
                    )?;
                    if turns.contains(&bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &conversation,
                        subject,
                        &source.turn_id,
                    )) {
                        if matches.len() >= limit {
                            return Err(Error::config(
                                "transcript_factual_source_budget",
                                "factual owner withdrawal exceeds the pinned join budget",
                            ));
                        }
                        matches.push(entry);
                        break;
                    }
                }
            }
            session.checkpoint_catalog_batch()?;
        }
        Ok(matches)
    }

    pub(crate) fn withdrawal_graph_manifests<'a>(
        &self,
        space: &str,
        owners: impl Iterator<Item = &'a GovernedMemoryOwnerRef>,
        limit: usize,
    ) -> Result<Vec<MemoryGraphScopeManifest>> {
        let candidates = owners
            .map(governed_memory_recall_candidate_id)
            .collect::<Vec<_>>();
        let mut session = self.engine.open_immutable_read_session(self.capacity)?;
        session.begin_catalog_scan()?;
        let mut manifests = Vec::new();
        let mut after = String::new();
        loop {
            let keys =
                session.json_keys_with_prefix(MEMORY_GRAPH_MANIFEST_NAMESPACE, "", &after, 64)?;
            let Some(last) = keys.last() else { break };
            after.clone_from(last);
            for key in keys {
                let value = session
                    .read_json_known_keys(&[(
                        MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
                        key.clone(),
                    )])?
                    .pop()
                    .and_then(|item| item.value)
                    .ok_or_else(missing_manifest)?;
                if let Some(manifest) = affected_manifest(space, &candidates, &key, value)? {
                    if manifests.len() >= limit {
                        return Err(store_budget_error(
                            "affected graph scopes exceed withdrawal budget",
                        ));
                    }
                    manifests.push(manifest);
                }
                session.checkpoint_catalog_batch()?;
            }
        }
        Ok(manifests)
    }
}

fn missing_manifest() -> Error {
    Error::config_code("graph_withdrawal", "missing_manifest")
}

// Collect typed owner links while expanding the already admitted factual
// dependencies. Do not deserialize every retained version a second time.
#[derive(Default)]
pub(in crate::store_internal) struct Withdrawal<'a> {
    space: &'a str,
    turns: BTreeSet<&'a str>,
    mutates_versions: bool,
    owners: BTreeSet<GovernedMemoryOwnerRef>,
}

impl<'a> Withdrawal<'a> {
    pub(in crate::store_internal) fn new(request: &'a StoreTransactionRequest) -> Self {
        let Some(batch) = &request.governed_batch else {
            return Self::default();
        };
        let mut result = Self {
            space: &batch.scope.memory_space_id,
            mutates_versions: super::governed_write_plane::mutates_factual_versions(batch),
            ..Self::default()
        };
        for mutation in &request.mutations {
            if let StoreEngineMutation::PutJson {
                namespace,
                key,
                value,
            } = mutation
            {
                if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && withdraws_source(value) {
                    result.turns.insert(key);
                }
            }
        }
        result
    }

    pub(in crate::store_internal) fn current_only(&self) -> bool {
        !self.turns.is_empty() && !self.mutates_versions
    }

    pub(super) fn is_transcript_withdrawal(&self) -> bool {
        !self.turns.is_empty()
    }

    pub(super) fn observe(&mut self, owner: &GovernedMemoryOwnerRef, source_key: &str) {
        if self.turns.contains(source_key) {
            self.owners.insert(owner.clone());
        }
    }

    // Repeat discovery inside the write fence. A graph may have been
    // published between planning and commit, including on another subject.
    pub(in crate::store_internal) fn enqueue_graph_scopes(
        &self,
        capacity: StoreCapacityBudget,
        visited: &BTreeSet<(String, String)>,
        pending: &mut BTreeSet<(String, String)>,
        page: &mut Page<'_>,
        mut read_json: impl FnMut(&str, &str, usize) -> Result<Option<serde_json::Value>>,
    ) -> Result<()> {
        if self.owners.is_empty() {
            return Ok(());
        }
        let candidates = self
            .owners
            .iter()
            .map(governed_memory_recall_candidate_id)
            .collect::<Vec<_>>();
        let mut prefixes = Vec::new();
        visit_keys(page, MEMORY_GRAPH_MANIFEST_NAMESPACE, "", |key| {
            let value = read_json(
                MEMORY_GRAPH_MANIFEST_NAMESPACE,
                &key,
                capacity.snapshot_max_bytes,
            )?
            .ok_or_else(missing_manifest)?;
            if let Some(manifest) = affected_manifest(self.space, &candidates, &key, value)? {
                if prefixes.len() >= capacity.kv_max_entries {
                    return Err(store_budget_error(
                        "affected graph scopes exceed withdrawal budget",
                    ));
                }
                prefixes.push(format!("scope:{}:doc:", manifest.scope_digest));
            }
            Ok(())
        })?;
        for prefix in prefixes {
            for ns in GRAPH_NAMESPACES {
                let mut count = 0;
                visit_keys(page, ns, &prefix, |key| {
                    count += 1;
                    let address = (ns.to_owned(), key);
                    if !visited.contains(&address) {
                        pending.insert(address);
                    }
                    if visited.len().saturating_add(pending.len()) > capacity.kv_max_entries {
                        return Err(store_budget_error(
                            "withdrawal graph exceeds address budget",
                        ));
                    }
                    Ok(())
                })?;
                if ns == MEMORY_GRAPH_MANIFEST_NAMESPACE && count != 1 {
                    return Err(Error::config_code(
                        "graph_withdrawal",
                        "invalid_manifest_count",
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn withdraws_source(value: &serde_json::Value) -> bool {
    bm_core::memory::TranscriptTurnHeader::deserialize(value).is_ok_and(|header| {
        header.turn_phase.is_settled()
            && header.redaction_state != TranscriptRedactionState::RawAvailable
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withdrawal_pages_manifests_and_charges_only_matching_graph_addresses() {
        let owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "target");
        let mut documents = BTreeMap::new();
        let mut expected = BTreeSet::new();
        // Two mounts of this owner, one identical owner in a different space,
        // and enough unrelated subjects to cross a catalog page.
        for i in 0..75 {
            let space = if i == 1 { "other" } else { "space" };
            let subject = format!("subject-{i}");
            let related = i == 0 || i == 74;
            let graph_owner = if related || i == 1 {
                owner.clone()
            } else {
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    format!("unrelated-{i}"),
                )
            };
            let plan = build_memory_graph_persistence_plan(
                space,
                &subject,
                1,
                vec![MemoryGraphNode {
                    node_id: "node".into(),
                    kind: MemoryGraphNodeKind::MemoryRecord,
                    label: "fixture".into(),
                    evidence_refs: vec!["evidence:withdrawal".into()],
                }],
                vec![],
                vec![EvidenceBacklink {
                    source_kind: "long_term_memory".into(),
                    source_id: "evidence:withdrawal".into(),
                    fingerprint: "fp:withdrawal".into(),
                }],
                vec![MemoryGraphOwnerBinding {
                    node_id: "node".into(),
                    owner_ref: graph_owner,
                    owner_revision: 1,
                    visible: true,
                }],
            );
            assert!(plan.accepted, "{:?}", plan.failures);
            let manifest = plan.scope_manifest.unwrap();
            let key = memory_graph_scope_manifest_key(space, &subject);
            let node = plan.node_memberships[0].document_key.clone();
            // Discovery must also select the affected scope whose expected
            // secondary index is absent. Post-image validation rejects it.
            for (ns, key, value) in [
                (
                    MEMORY_GRAPH_MANIFEST_NAMESPACE,
                    key,
                    serde_json::to_value(&manifest).unwrap(),
                ),
                (MEMORY_GRAPH_NODE_NAMESPACE, node, serde_json::Value::Null),
                (
                    MEMORY_GRAPH_INDEX_NAMESPACE,
                    manifest.recall_indexes[0].storage_key.clone(),
                    serde_json::Value::Null,
                ),
            ] {
                if i == 74 && ns == MEMORY_GRAPH_INDEX_NAMESPACE {
                    continue;
                }
                let address = (ns.to_string(), key);
                if related {
                    expected.insert(address.clone());
                }
                documents.insert(address, value);
            }
        }
        let mut pending = BTreeSet::new();
        let mut capacity = StoreCapacityBudget::full();
        capacity.kv_max_entries = expected.len();
        let withdrawal = Withdrawal {
            space: "space",
            owners: BTreeSet::from([owner]),
            ..Default::default()
        };
        withdrawal
            .enqueue_graph_scopes(
                capacity,
                &BTreeSet::new(),
                &mut pending,
                &mut |ns, prefix, after, count| {
                    Ok(crate::store_internal::transaction::json_prefix_keys(
                        &documents, ns, prefix, after, count,
                    ))
                },
                |ns, key, _| {
                    assert_eq!(ns, MEMORY_GRAPH_MANIFEST_NAMESPACE);
                    Ok(documents.get(&(ns.into(), key.into())).cloned())
                },
            )
            .unwrap();
        assert_eq!(pending, expected);
    }

    #[test]
    fn withdraws_source_recognizes_settled_redacted_turn_headers_only() {
        let key = ConversationKey::new("space", "sdk.direct", "conv-1").unwrap();
        let delta = CanonicalTurnDelta {
            turn_id: "turn-1".into(),
            subject: "subject-1".into(),
            conversation: ConversationScope {
                channel: "sdk.direct".into(),
                chat_id: "conv-1".into(),
                conversation_id: Some("conv-1".into()),
            },
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "sdk.direct".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            input_messages: vec![TranscriptInputMessage::user("hello").with_observed_at(10)],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant("world").with_observed_at(11),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            actor: None,
            candidate_ids: Vec::new(),
        };
        let record = TranscriptTurnRecord::from_delta(&key, 1, &delta, Vec::new(), 12).unwrap();
        let budget = bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        );
        let (mut header, _, _) =
            bm_core::memory::canonical_turn_to_v33_records(&record, 1, 1, &budget).unwrap();

        // Settled RawAvailable header is not a withdrawal.
        assert!(!withdraws_source(&serde_json::to_value(&header).unwrap()));

        // Settled Masked header is a withdrawal.
        header.redaction_state = TranscriptRedactionState::Masked;
        header.lifecycle_state = TranscriptLifecycleState::Masked;
        assert!(withdraws_source(&serde_json::to_value(&header).unwrap()));

        // Settled RawDeleted header is a withdrawal.
        header.redaction_state = TranscriptRedactionState::RawDeleted;
        header.lifecycle_state = TranscriptLifecycleState::RawDeleted;
        assert!(withdraws_source(&serde_json::to_value(&header).unwrap()));

        // Open header is never treated as a settled source withdrawal.
        header.turn_phase = bm_core::memory::TurnPhase::Open;
        header.redaction_state = TranscriptRedactionState::Masked;
        assert!(!withdraws_source(&serde_json::to_value(&header).unwrap()));

        // Legacy TranscriptTurnRecord JSON is ignored (Store v33 only stores TranscriptTurnHeader).
        let mut legacy = record;
        legacy.redaction_state = TranscriptRedactionState::Masked;
        assert!(!withdraws_source(&serde_json::to_value(&legacy).unwrap()));
    }
}
