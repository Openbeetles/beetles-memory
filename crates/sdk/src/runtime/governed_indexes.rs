use super::*;
use crate::store_internal::perception::{
    perception_episode_storage_key, PERCEPTION_EPISODE_NAMESPACE,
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
            crate::store_internal::transcript_turn_storage_key(&key, subject, &source.turn_id);
        let overlay = changed.iter().find(|(_, after)| {
            after.key == key && after.subject == subject && after.turn_id == source.turn_id
        });
        let record = match overlay {
            Some((_, after)) => Some(after.clone()),
            None => reader
                .read_known_json_docs("conversation_transcript", &[physical_key])?
                .into_iter()
                .next()
                .map(|doc| {
                    bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(doc.value)
                })
                .transpose()
                .map_err(|error| Error::config("long_term_source_evidence", error.to_string()))?,
        };
        if record
            .as_ref()
            .is_some_and(|record| source.is_available_in(record))
        {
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
            .map(|document| {
                crate::store_internal::perception::decode_episode_source_identity(&document.value)
                    .map(|(r, _, _)| r)
            })
            .transpose()?;
        if episode_ref.as_ref() != Some(source) {
            return Ok(projected.redact_perception_derived());
        }
    }
    Ok(projected)
}

/// Composes factual evidence indexes into the existing Transcript lifecycle transaction.
/// The accepted factual material is deliberately not rewritten.
pub(crate) fn plan_transcript_factual_source_withdrawal_excluding(
    store: &StorePlatform,
    space: &str,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    budget: &RuntimeBudgetReport,
    purged_owner_ids: &BTreeSet<String>,
) -> Result<MemoryStoreMutationPlan> {
    let withdrawn = changed
        .iter()
        .filter(|(before, after)| {
            before.redaction_state == bm_core::memory::TranscriptRedactionState::RawAvailable
                && after.redaction_state != bm_core::memory::TranscriptRedactionState::RawAvailable
        })
        .collect::<Vec<_>>();
    if withdrawn.is_empty() {
        return Ok(MemoryStoreMutationPlan::default());
    }
    let owners = store.memory_space_long_term_memory_read_store(space)?;
    let entries = owners.list(usize::MAX)?;
    if entries.len() > budget.governed_state_budget.max_validity_joins {
        return Err(Error::config(
            "transcript_factual_source_budget",
            "factual owner withdrawal exceeds the pinned join budget",
        ));
    }
    let mut changes = BTreeMap::new();
    let mut rejected_by_owner = BTreeMap::new();
    for entry in entries {
        if purged_owner_ids.contains(&entry.id) {
            continue;
        }
        let affected = entry.transcript_sources.iter().any(|source| {
            withdrawn.iter().any(|(_, after)| {
                source.memory_space_id == after.key.memory_space_id
                    && source.channel_id == after.key.channel_id
                    && source.conversation_id == after.key.conversation_id
                    && source.subject_id.as_deref() == Some(after.subject.as_str())
                    && source.turn_id == after.turn_id
            })
        });
        if !affected {
            continue;
        }
        let projected = project_long_term_evidence(store, &entry, changed)?;
        let rejected = entry
            .transcript_sources
            .iter()
            .filter(|source| !projected.transcript_sources.contains(source))
            .map(TranscriptEvidenceRef::display_citation)
            .collect_btree_set();
        rejected_by_owner.insert(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id.clone()),
            rejected,
        );
        let facet = if projected.content.is_empty() {
            None
        } else {
            Some(Box::new(
                build_long_term_memory_facet_index_doc(
                    &projected,
                    space.to_string(),
                    vec![space.to_string()],
                    1,
                )
                .map_err(|error| {
                    Error::config("transcript_factual_source_facet", error.to_string())
                })?,
            ))
        };
        changes.insert(
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id),
            facet,
        );
    }
    let mut plan = plan_governed_owner_facet_index_changes(store, space, changes, space)?;
    if rejected_by_owner.is_empty() {
        return Ok(plan);
    }
    let manifests = store.read_json_namespace(MEMORY_GRAPH_MANIFEST_NAMESPACE)?;
    if manifests.len() > budget.governed_state_budget.max_validity_joins {
        return Err(Error::config(
            "transcript_factual_source_budget",
            "graph scopes exceed the pinned join budget",
        ));
    }
    for document in manifests {
        let manifest: MemoryGraphScopeManifest =
            bm_core::compact_runtime::json::from_value(document.value).map_err(|error| {
                Error::config("transcript_factual_source_graph", error.to_string())
            })?;
        if manifest.memory_space_id != space {
            continue;
        }
        let closure = load_memory_graph_closure(
            store,
            &manifest,
            &manifest.recall_indexes,
            Some(GraphClosureLoadLimits {
                max_nodes: budget.graph_expansion_budget.max_graph_nodes_loaded,
                max_edges: budget.graph_expansion_budget.max_graph_edges_loaded,
                max_backlinks: budget.graph_expansion_budget.max_backlinks_loaded,
            }),
        )
        .map_err(|failures| Error::config("transcript_factual_source_graph", failures.join(",")))?;
        let mut nodes = closure.nodes.clone();
        let rejected_by_node = closure
            .node_memberships
            .iter()
            .filter_map(|membership| {
                rejected_by_owner
                    .get(&membership.owner_ref)
                    .map(|denied| (membership.node_id.clone(), denied))
            })
            .collect_btree_map();
        for node in &mut nodes {
            if let Some(denied) = rejected_by_node.get(&node.node_id) {
                node.evidence_refs
                    .retain(|reference| !denied.contains(reference));
            }
        }
        nodes.retain(|node| !node.evidence_refs.is_empty());
        let ids = nodes
            .iter()
            .map(|node| node.node_id.as_str())
            .collect_btree_set();
        let mut edges = closure.edges.clone();
        for edge in &mut edges {
            edge.evidence_refs.retain(|reference| {
                ![&edge.from_node_id, &edge.to_node_id].iter().any(|node| {
                    rejected_by_node
                        .get(*node)
                        .is_some_and(|denied| denied.contains(reference))
                })
            });
        }
        edges.retain(|edge| {
            !edge.evidence_refs.is_empty()
                && ids.contains(edge.from_node_id.as_str())
                && ids.contains(edge.to_node_id.as_str())
        });
        let evidence = nodes
            .iter()
            .flat_map(|node| &node.evidence_refs)
            .chain(edges.iter().flat_map(|edge| &edge.evidence_refs))
            .collect_btree_set();
        let backlinks = closure
            .backlinks
            .iter()
            .filter(|backlink| evidence.contains(&backlink.source_id))
            .cloned()
            .collect::<Vec<_>>();
        if nodes == closure.nodes && edges == closure.edges && backlinks == closure.backlinks {
            continue;
        }
        merge_json_preconditions(
            &mut plan.preconditions,
            memory_graph_closure_preconditions(
                Some(&closure),
                space,
                &manifest.mounted_subject_id,
            )?,
        )?;
        if nodes.is_empty() {
            plan.mutations
                .extend(memory_graph_closure_delete_mutations(&closure));
            continue;
        }
        let bindings = closure
            .node_memberships
            .iter()
            .filter(|member| ids.contains(member.node_id.as_str()))
            .map(|member| MemoryGraphOwnerBinding {
                node_id: member.node_id.clone(),
                owner_ref: member.owner_ref.clone(),
                owner_revision: member.owner_revision,
                visible: true,
            })
            .collect();
        let graph = plan_temporal_memory_graph_write(
            "transcript.source_withdrawal",
            nodes,
            edges,
            backlinks,
        );
        if !graph.accepted {
            return Err(Error::config(
                "transcript_factual_source_graph",
                graph.gate_failures.join(","),
            ));
        }
        let persistence = build_memory_graph_persistence_plan(
            space.to_string(),
            manifest.mounted_subject_id.clone(),
            checked_next_persisted_revision(manifest.manifest_generation, "graph_generation")?,
            graph.nodes.clone(),
            graph.edges.clone(),
            graph.backlinks.clone(),
            bindings,
        );
        if !persistence.accepted {
            return Err(Error::config(
                "transcript_factual_source_graph",
                persistence.failures.join(","),
            ));
        }
        plan.mutations.extend(
            temporal_memory_graph_plan_mutations(&graph, &persistence, Some(&closure))?.mutations,
        );
    }
    Ok(plan)
}
