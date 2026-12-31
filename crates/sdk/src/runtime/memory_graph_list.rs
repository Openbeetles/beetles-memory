//! Inspection keeps the whole graph and its live owners in one authorized read.
use super::*;
use crate::runtime::recall_store::RecallReadContext as RecallImmutableReadContext;
use crate::runtime::transcript_store::cursor::MountCursorSeed;
use bm_core::memory::{
    canonical_recall_evidence_group, memory_graph_scope_revision_key,
    validate_memory_graph_physical_chain, MemoryGraphInspectView, MemoryGraphListReport,
    MemoryGraphListRequest, MemoryGraphPageBacklink, MemoryGraphPageEdge, MemoryGraphPageNode,
    MemoryGraphPublicSourceKind, MemoryGraphReadState, ProceduralLearningReadAvailabilityV1,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
mod evidence;
mod page;
use page::GraphPage;

enum EligibleNodeSource {
    LongTerm {
        topic: String,
        canonical_entities: Vec<bm_core::memory::CanonicalEntityRef>,
        updated_at: u64,
    },
    EvidenceDocument(evidence::EvidenceDisplaySummary),
}

struct EligibleNodeDisplay {
    owner_plane: GovernedMemoryOwnerPlane,
    source: EligibleNodeSource,
}

const STAGE: &str = "memory_graph.list";
fn budget_exceeded() -> Error {
    Error::config_code(STAGE, "graph_read_budget_exceeded")
}
fn invalid_cursor() -> Error {
    Error::invalid_input(STAGE, "invalid graph cursor")
}

// Preserve the public error class and stage without rendering arbitrary
// backend paths, untrusted serde payloads or private owner addresses.
fn safe_read_error(error: Error) -> Error {
    let stage = error.stage();
    match error {
        Error::Config { stage: STAGE, .. } | Error::Conflict { stage: STAGE, .. } => error,
        Error::CapabilityUnavailable { .. } => error,
        Error::Config {
            stage: "store_budget_exceeded",
            ..
        } => budget_exceeded(),
        Error::Config { .. } => Error::config_code(stage, "graph_read_failed"),
        Error::Conflict { .. } => Error::conflict(stage, "graph_read_conflict"),
        Error::InvalidInput { .. } => Error::invalid_input_code(stage, "graph_read_rejected"),
        Error::NotFound { .. } => Error::not_found(stage, "graph_owner_unavailable"),
        Error::Io { source, .. } => Error::io(stage, source.kind().into()),
        Error::Storage { .. } => Error::Storage {
            source: None,
            stage,
        },
        Error::Other { .. } => Error::config_code(stage, "graph_read_failed"),
        error => error,
    }
}

struct Budget<'a> {
    report: &'a RuntimeBudgetReport,
    start: Instant,
    bytes: std::cell::Cell<usize>,
    projection_bytes: std::cell::Cell<usize>,
}
impl Budget<'_> {
    fn checkpoint(&self) -> Result<()> {
        if self.start.elapsed() >= Duration::from_millis(self.report.resource_snapshot.ttl_ms) {
            return Err(budget_exceeded());
        }
        Ok(())
    }
    fn response_limit(&self) -> usize {
        self.report
            .adapter_budget
            .http_body_max_bytes
            .min(self.report.store_budget.export_max_bytes)
    }
    fn finish(
        &self,
        receipt: &crate::runtime::recall_store::RecallReadMetrics,
        answer: &MemoryGraphListReport,
    ) -> Result<()> {
        // The receipt counts every distinct read in the same session, including
        // owner versions, claims, authorization and the negative reads.
        let input = receipt.json_bytes.saturating_add(receipt.blob_bytes);
        let size = serde_json::to_vec(answer)
            .map_err(|_| budget_exceeded())?
            .len();
        if receipt.entry_count > self.report.store_budget.kv_max_entries
            || input > self.report.store_budget.snapshot_max_bytes
            || input
                .saturating_add(self.projection_bytes.get())
                .saturating_add(size) as u64
                > self.report.store_working_set.max_staging_bytes
            || size > self.response_limit()
        {
            return Err(budget_exceeded());
        }
        self.checkpoint()
    }
    fn charge(&self, doc: &serde_json::Value) -> Result<()> {
        let bytes = self.bytes.get().saturating_add(
            serde_json::to_vec(doc)
                .map_err(|_| budget_exceeded())?
                .len(),
        );
        if bytes > self.report.store_budget.snapshot_max_bytes
            || bytes as u64 > self.report.store_working_set.max_staging_bytes
        {
            return Err(budget_exceeded());
        }
        self.bytes.set(bytes);
        self.checkpoint()
    }
}

// The shared closure verifier reports missing, corrupt and unreadable documents
// through one diagnostics type. Preserve I/O and budget errors independently.
struct GraphReader<'a, 's> {
    context: RefCell<&'a mut RecallImmutableReadContext<'s>>,
    failure: RefCell<Option<Error>>,
    budget: &'a Budget<'a>,
}
impl RuntimeKnownJsonRead for GraphReader<'_, '_> {
    fn read_known_json_docs(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RuntimeKnownJsonDoc>> {
        if self.failure.borrow().is_some() {
            return Err(Error::config_code(STAGE, "read_aborted"));
        }
        let mut output = Vec::with_capacity(keys.len());
        let result = (|| -> Result<()> {
            for batch in keys.chunks(32) {
                self.budget.checkpoint()?;
                let addresses = batch
                    .iter()
                    .map(|key| (namespace.to_owned(), key.clone()))
                    .collect::<Vec<_>>();
                for ((_, key), value) in self
                    .context
                    .borrow_mut()
                    .read_json_values_transient(&addresses)?
                {
                    if let Some(value) = value {
                        self.budget.charge(&value)?;
                        output.push(RuntimeKnownJsonDoc { key, value });
                    }
                }
            }
            Ok(())
        })();
        if let Err(err) = result {
            *self.failure.borrow_mut() = Some(err);
            return Err(Error::config_code(STAGE, "read_failed"));
        }
        Ok(output)
    }
}

impl MemoryRuntime {
    pub fn list_memory_graph(
        &self,
        request: MemoryGraphListRequest,
    ) -> Result<MemoryGraphListReport> {
        self.ensure_operation_visibility(STAGE, self.capabilities.memory_graph_inspect)?;
        if request.view == MemoryGraphInspectView::Operator {
            self.ensure_operation_visibility(STAGE, self.capabilities.inspection)?;
        }
        if request.limit == 0 {
            return Err(Error::invalid_input(STAGE, "limit must be positive"));
        }
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.list_memory_graph(request));
        }
        let store = &self.config.store_platform;
        let report = self.runtime_budget();
        let budget = Budget {
            report: &report,
            start: Instant::now(),
            bytes: std::cell::Cell::new(0),
            projection_bytes: std::cell::Cell::new(0),
        };
        let limits = report.graph_expansion_budget;
        if limits.max_graph_nodes_loaded == 0 {
            return Err(budget_exceeded());
        }
        let now = self.config.clock.now_secs();
        let scope = &self.config.scoped_runtime;
        let space = &self.config.memory_space_id;
        let subject = &scope.mounted_subject_id;
        let page = GraphPage::new(self, request, &store.mount_cursor_seed, now)?;
        let session = store
            .recall_store()
            .with_read_session(
                &report,
                store.subject_authority().map(Arc::as_ref),
                |context| {
                    let availability = if page.include_procedures()
                        && self.capabilities.governed_state.procedural_recall.visible
                    {
                        context.materialize_subject_learning_fence(space, subject)?
                    } else {
                        None
                    };
                    let key = memory_graph_scope_manifest_key(space, subject);
                    let revision_key = memory_graph_scope_revision_key(space, subject);
                    let Some(value) =
                        context.read_json_value(MEMORY_GRAPH_MANIFEST_NAMESPACE, &key)?
                    else {
                        if context.graph_has_residue(space, subject)? {
                            return page.damaged(availability);
                        }
                        return page.empty(availability);
                    };
                    budget.charge(&value)?;
                    let Ok(manifest) = serde_json::from_value::<MemoryGraphScopeManifest>(value)
                    else {
                        return page.damaged(availability);
                    };
                    if manifest.memory_space_id != *space
                        || manifest.mounted_subject_id != *subject
                        || manifest.revision.storage_key != revision_key
                        || !validate_memory_graph_scope_manifest(&manifest).verified
                    {
                        return page.damaged(availability);
                    }
                    if manifest.node_count > limits.max_graph_nodes_loaded
                        || manifest.edge_count > limits.max_graph_edges_loaded
                        || manifest.backlink_count > limits.max_backlinks_loaded
                        || manifest.index_count > limits.max_graph_nodes_loaded
                    {
                        return Err(budget_exceeded());
                    }
                    let reader = GraphReader {
                        context: RefCell::new(context),
                        failure: RefCell::new(None),
                        budget: &budget,
                    };
                    let graph = load_memory_graph_closure(
                        &reader,
                        &manifest,
                        &manifest.recall_indexes,
                        Some(GraphClosureLoadLimits {
                            max_nodes: limits.max_graph_nodes_loaded,
                            max_edges: limits.max_graph_edges_loaded,
                            max_backlinks: limits.max_backlinks_loaded,
                        }),
                    );
                    if let Some(err) = reader.failure.into_inner() {
                        return Err(err);
                    }
                    let Ok(graph) = graph else {
                        return page.damaged(availability);
                    };
                    let owners = graph
                        .node_memberships
                        .iter()
                        .map(|m| &m.owner_ref)
                        .collect::<BTreeSet<_>>();
                    if owners.len() > report.governed_state_budget.max_validity_joins {
                        return Err(budget_exceeded());
                    }
                    let mut evidence = evidence::EvidenceClaims::default();
                    for owner in owners {
                        budget.checkpoint()?;
                        if owner.owner_plane == GovernedMemoryOwnerPlane::EvidenceDocument {
                            if !evidence.materialize(
                                context,
                                space,
                                &owner.owner_id,
                                now,
                                &budget,
                            )? {
                                return page.damaged(availability);
                            }
                            continue;
                        }
                        match self.materialize_recall_owner(context, owner, &report) {
                            // The graph already passed the requested owner and graph limits.
                            // Missing or inconsistent retained history is an integrity fault.
                            Err(error)
                                if matches!(
                                    error.stage(),
                                    "recall_immutable_read_decode"
                                        | "long_term_version_head_binding"
                                        | "recall_long_term_owner_closure"
                                        | "long_term_version_scope_manifest"
                                ) =>
                            {
                                return page.damaged(availability)
                            }
                            result => result?,
                        }
                        if owner.owner_plane == GovernedMemoryOwnerPlane::LongTerm {
                            let key = scoped_long_term_control_storage_key(
                                space,
                                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                                &owner.owner_id,
                            )?;
                            context.read_json_value(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &key)?;
                            let facet = scoped_memory_facet_owner_storage_key(space, space, owner)
                                .map_err(|_| Error::config_code(STAGE, "invalid_owner_scope"))?;
                            context.read_json_value(MEMORY_FACET_INDEX_NAMESPACE, &facet)?;
                        }
                    }
                    self.materialize_visual_long_term_sources(context, &report)?;
                    self.materialize_long_term_governed_evidence_sources(context, &report)?;
                    let view = context.take_materialized_view();
                    let bindings = match self.graph_owner_bindings_from_read_view(
                        &view,
                        &view,
                        &graph.node_memberships,
                    ) {
                        Ok(bindings) => bindings,
                        Err(_) => return page.damaged(availability),
                    };
                    if !validate_memory_graph_physical_chain(
                        &manifest,
                        &graph.indexes,
                        &graph.node_memberships,
                        &graph.edge_memberships,
                        &graph.backlink_memberships,
                        &graph.nodes,
                        &graph.edges,
                        &graph.backlinks,
                        &bindings,
                    )
                    .verified
                    {
                        return page.damaged(availability);
                    }
                    let material = self.build_materialized_long_term_recall_states(
                        &view,
                        crate::MemoryRecallTemporalOperation::Current,
                        &report,
                        now,
                    )?;
                    let visible = self
                        .materialized_visible_long_term_entries(
                            &view,
                            &material.owner_states,
                            crate::MemoryRecallTemporalOperation::Current,
                        )?
                        .into_iter()
                        .map(|entry| (entry.id.clone(), entry))
                        .collect::<BTreeMap<_, _>>();
                    let mut eligible = BTreeMap::new();
                    for binding in bindings.into_iter().filter(|binding| binding.visible) {
                        let owner = &binding.owner_ref;
                        let source = match owner.owner_plane {
                            GovernedMemoryOwnerPlane::LongTerm => {
                                let key = scoped_long_term_control_storage_key(
                                    space,
                                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                                    &owner.owner_id,
                                )?;
                                if view
                                    .json_value(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, &key)
                                    .is_some()
                                {
                                    continue;
                                }
                                let Some(entry) = visible.get(&owner.owner_id) else {
                                    continue;
                                };
                                if entry.owner_revision != binding.owner_revision {
                                    continue;
                                }
                                EligibleNodeSource::LongTerm {
                                    topic: entry.topic.clone(),
                                    canonical_entities: entry.canonical_entities.clone(),
                                    updated_at: entry.updated_at,
                                }
                            }
                            GovernedMemoryOwnerPlane::EvidenceDocument
                                if evidence.current(&owner.owner_id) =>
                            {
                                let Some(summary) = evidence.summary(&owner.owner_id) else {
                                    continue;
                                };
                                EligibleNodeSource::EvidenceDocument(summary.clone())
                            }
                            _ => continue,
                        };
                        eligible.insert(
                            binding.node_id,
                            EligibleNodeDisplay {
                                owner_plane: owner.owner_plane,
                                source,
                            },
                        );
                    }
                    budget.checkpoint()?;
                    let answer = page.project(&graph, eligible, availability, &budget)?;
                    budget.checkpoint()?;
                    Ok(answer)
                },
            )
            .map_err(safe_read_error)?;
        let answer = session.value;
        budget.finish(&session.metrics, &answer)?;
        Ok(answer)
    }
}
