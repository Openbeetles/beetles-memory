//! Clean `StorageSnapshot`-backed LongTerm factual evidence projection and atomic
//! transcript factual source withdrawal planner (facet + Memory Graph).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    build_long_term_memory_facet_index_doc, build_memory_graph_persistence_plan,
    plan_temporal_memory_graph_write, ConversationKey, EvidenceBacklink, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, LongTermMemoryEntry, MemoryGraphOwnerBinding, TranscriptEvidenceRef,
    TranscriptRedactionState, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::runtime::perception_store::episode_contract::perception_episode_storage_key;
use crate::runtime::perception_store::{
    decode_episode_source_identity, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
};
use crate::runtime::recall_store::graph_facet::{
    withdrawal_facts_in_snapshot, withdrawal_graph_manifests_in_snapshot,
};
use crate::runtime::soul_store::withdrawal::merge_json_preconditions;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

use super::capsule_store::ScopedOwnerMutationPlan;
use super::facet_planner::plan_governed_owner_facet_index_changes_in_snapshot;
use super::graph_closure::{
    load_memory_graph_closure_in_snapshot, memory_graph_closure_delete_mutations,
    memory_graph_closure_preconditions, temporal_memory_graph_plan_mutations,
    GraphClosureLoadLimits,
};

pub(crate) fn project_long_term_evidence_in_snapshot(
    snap: &dyn StorageSnapshot,
    entry: &LongTermMemoryEntry,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
) -> Result<LongTermMemoryEntry> {
    project_long_term_evidence_with_headers_in_snapshot(snap, entry, changed, &[])
}

pub(crate) fn project_long_term_evidence_with_headers_in_snapshot(
    snap: &dyn StorageSnapshot,
    entry: &LongTermMemoryEntry,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    changed_headers: &[(TranscriptTurnHeader, TranscriptTurnHeader)],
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
        let physical_key = TranscriptTurnHeader::storage_key_for(&key, subject, &source.turn_id);
        let header_overlay = changed_headers.iter().find(|(_, after)| {
            after.key == key
                && after.mounted_subject_id == subject
                && after.turn_id == source.turn_id
        });
        let is_available = match header_overlay {
            Some((_, after_header)) => source.is_available_for_fact_header(
                after_header,
                entry.subject_visibility.private_scope(),
            ),
            None => {
                let record_overlay = changed.iter().find(|(_, after)| {
                    after.key == key && after.subject == subject && after.turn_id == source.turn_id
                });
                match record_overlay {
                    Some((_, after)) => source
                        .is_available_for_fact(after, entry.subject_visibility.private_scope()),
                    None => snap
                        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &physical_key)?
                        .map(bm_core::compact_runtime::json::from_value::<TranscriptTurnHeader>)
                        .transpose()
                        .map_err(|error| {
                            Error::config("long_term_source_evidence", error.to_string())
                        })?
                        .is_some_and(|header| {
                            source.is_available_for_fact_header(
                                &header,
                                entry.subject_visibility.private_scope(),
                            )
                        }),
                }
            }
        };
        if is_available {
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
        if snap
            .get_json(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &key)?
            .is_some()
        {
            return Ok(projected.redact_perception_derived());
        }
        let episode_ref = snap
            .get_json(PERCEPTION_EPISODE_NAMESPACE, &key)?
            .map(|value| decode_episode_source_identity(&value).map(|(r, _, _)| r))
            .transpose()?;
        if episode_ref.as_ref() != Some(source) {
            return Ok(projected.redact_perception_derived());
        }
    }
    Ok(projected)
}

/// Composes atomic factual facet & Memory Graph withdrawal mutations into a transcript
/// lifecycle transaction without mutating accepted LongTerm material.
pub(crate) fn plan_transcript_factual_source_withdrawal_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    budget: &RuntimeBudgetReport,
    purged_owner_ids: &BTreeSet<String>,
) -> Result<ScopedOwnerMutationPlan> {
    plan_transcript_factual_source_withdrawal_with_headers_in_snapshot(
        snap,
        space,
        changed,
        &[],
        budget,
        purged_owner_ids,
    )
}

fn header_withdrew_factual_source(
    before: &TranscriptTurnHeader,
    after: &TranscriptTurnHeader,
) -> bool {
    if before.redaction_state == TranscriptRedactionState::RawAvailable
        && after.redaction_state != TranscriptRedactionState::RawAvailable
    {
        return true;
    }
    before
        .settled_summary
        .as_ref()
        .zip(after.settled_summary.as_ref())
        .is_some_and(|(b_sum, a_sum)| {
            a_sum.message_refs.iter().any(|a_msg| {
                a_msg.raw_deleted
                    && b_sum
                        .message_refs
                        .iter()
                        .any(|b_msg| b_msg.message_id == a_msg.message_id && !b_msg.raw_deleted)
            })
        })
}

pub(crate) fn plan_transcript_factual_source_withdrawal_with_headers_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    changed_headers: &[(TranscriptTurnHeader, TranscriptTurnHeader)],
    budget: &RuntimeBudgetReport,
    purged_owner_ids: &BTreeSet<String>,
) -> Result<ScopedOwnerMutationPlan> {
    let mut withdrawn: BTreeSet<String> = changed_headers
        .iter()
        .filter(|(before, after)| header_withdrew_factual_source(before, after))
        .map(|(before, _)| {
            TranscriptTurnHeader::storage_key_for(
                &before.key,
                &before.mounted_subject_id,
                &before.turn_id,
            )
        })
        .collect();
    if changed_headers.is_empty() {
        withdrawn.extend(
            changed
                .iter()
                .filter(|(before, after)| {
                    before.redaction_state == TranscriptRedactionState::RawAvailable
                        && after.redaction_state != TranscriptRedactionState::RawAvailable
                })
                .map(|(before, _)| {
                    TranscriptTurnHeader::storage_key_for(
                        &before.key,
                        &before.subject,
                        &before.turn_id,
                    )
                }),
        );
    }
    if withdrawn.is_empty() {
        return Ok(ScopedOwnerMutationPlan::default());
    }
    let mut preconditions = Vec::new();
    let entries = withdrawal_facts_in_snapshot(
        snap,
        space,
        &withdrawn,
        purged_owner_ids,
        budget.governed_state_budget.max_validity_joins,
        &mut preconditions,
    )?;
    let mut changes = BTreeMap::new();
    let mut rejected_by_owner = BTreeMap::new();
    for entry in entries {
        let projected = project_long_term_evidence_with_headers_in_snapshot(
            snap,
            &entry,
            changed,
            changed_headers,
        )?;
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

    let mut plan =
        plan_governed_owner_facet_index_changes_in_snapshot(snap, space, changes, space)?;
    merge_json_preconditions(&mut plan.preconditions, preconditions)?;
    if rejected_by_owner.is_empty() {
        return Ok(plan);
    }

    let manifests = withdrawal_graph_manifests_in_snapshot(
        snap,
        space,
        rejected_by_owner.keys(),
        budget.governed_state_budget.max_validity_joins,
    )?;
    for manifest in manifests {
        let closure = load_memory_graph_closure_in_snapshot(
            snap,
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
        let rejected_by_node: BTreeMap<String, &BTreeSet<String>> = closure
            .node_memberships
            .iter()
            .filter_map(|membership| {
                rejected_by_owner
                    .get(&membership.owner_ref)
                    .map(|denied| (membership.node_id.clone(), denied))
            })
            .collect();
        for node in &mut nodes {
            if let Some(denied) = rejected_by_node.get(&node.node_id) {
                node.evidence_refs.retain(|r| !denied.contains(r));
            }
        }
        nodes.retain(|node| !node.evidence_refs.is_empty());
        let ids: BTreeSet<&str> = nodes.iter().map(|n| n.node_id.as_str()).collect();
        let mut edges = closure.edges.clone();
        for edge in &mut edges {
            edge.evidence_refs.retain(|r| {
                ![&edge.from_node_id, &edge.to_node_id].iter().any(|node| {
                    rejected_by_node
                        .get(*node)
                        .is_some_and(|denied| denied.contains(r))
                })
            });
        }
        edges.retain(|edge| {
            !edge.evidence_refs.is_empty()
                && ids.contains(edge.from_node_id.as_str())
                && ids.contains(edge.to_node_id.as_str())
        });
        let evidence: BTreeSet<&String> = nodes
            .iter()
            .flat_map(|n| &n.evidence_refs)
            .chain(edges.iter().flat_map(|e| &e.evidence_refs))
            .collect();
        let backlinks: Vec<EvidenceBacklink> = closure
            .backlinks
            .iter()
            .filter(|b| evidence.contains(&b.source_id))
            .cloned()
            .collect();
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
            .filter(|m| ids.contains(m.node_id.as_str()))
            .map(|m| MemoryGraphOwnerBinding {
                node_id: m.node_id.clone(),
                owner_ref: m.owner_ref.clone(),
                owner_revision: m.owner_revision,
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
        let next_gen = manifest.manifest_generation.checked_add(1).ok_or_else(|| {
            Error::config(
                "transcript_factual_source_graph",
                "graph_generation_overflow",
            )
        })?;
        let persistence = build_memory_graph_persistence_plan(
            space.to_string(),
            manifest.mounted_subject_id.clone(),
            next_gen,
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
