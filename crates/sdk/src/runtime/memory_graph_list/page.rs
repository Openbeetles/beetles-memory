use super::*;
use serde::{Deserialize, Serialize};
type Availability = Option<ProceduralLearningReadAvailabilityV1>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    binding: String,
    snapshot: String,
    after: String,
    as_of: u64,
    expires_at: u64,
}

pub(super) struct GraphPage<'a> {
    key: &'a MountCursorSeed,
    request: MemoryGraphListRequest,
    cursor: Option<Cursor>,
    binding: String,
    as_of: u64,
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::config_code(STAGE, "encoding_failed"))
}

fn refs(values: &[String], hidden: &BTreeSet<&String>) -> Vec<String> {
    values
        .iter()
        .filter(|id| !id.trim().is_empty() && !hidden.contains(id))
        .map(|id| canonical_recall_evidence_group(id))
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn accepts<T: PartialEq>(filter: &[T], value: &T) -> bool {
    filter.is_empty() || filter.contains(value)
}

const MAX_GRAPH_DISPLAY_LABEL_CHARS: usize = 128;
const MAX_GRAPH_CANONICAL_ENTITY_CHARS: usize = 64;
const MAX_GRAPH_CANONICAL_ENTITIES_PER_NODE: usize = 8;
const MAX_GRAPH_ENTITY_FILTER_CHARS: usize = 128;

fn sanitize_public_graph_display_label(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lowered = trimmed.to_lowercase();
    if lowered.contains('/')
        || lowered.contains('\\')
        || lowered.contains(":path:")
        || bm_core::memory::FORBIDDEN_PROJECTION_PRIVATE_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
    {
        return None;
    }
    let capped: String = trimmed.chars().take(max_chars).collect();
    let final_str = capped.trim();
    if final_str.is_empty() {
        None
    } else {
        Some(final_str.to_string())
    }
}

impl<'a> GraphPage<'a> {
    pub(super) fn new(
        runtime: &MemoryRuntime,
        mut request: MemoryGraphListRequest,
        key: &'a MountCursorSeed,
        now: u64,
    ) -> Result<Self> {
        let f = &mut request.filter;
        f.node_kinds.sort_by_key(|kind| *kind as u8);
        f.node_kinds.dedup();
        f.edge_kinds.sort_by_key(|kind| *kind as u8);
        f.edge_kinds.dedup();
        f.owner_planes.sort();
        f.owner_planes.dedup();
        if let Some(raw_filter) = f.entity_filter.take() {
            let trimmed = raw_filter.trim();
            if !trimmed.is_empty() {
                if trimmed.chars().count() > MAX_GRAPH_ENTITY_FILTER_CHARS {
                    return Err(Error::invalid_input(
                        STAGE,
                        "entity_filter exceeds maximum length",
                    ));
                }
                f.entity_filter = Some(trimmed.to_lowercase());
            }
        }
        let config = &runtime.config;
        let mount = &config.scoped_runtime;
        let binding = key.graph_tag(
            b"binding",
            &encode(&(
                &config.subject_authority_stamp.authority_digest,
                &config
                    .subject_registry
                    .active_ref(&mount.mounted_subject_id)?,
                &config
                    .subject_registry
                    .active_ref(&mount.actor_subject_id)?,
                mount,
                &config.scope.channel,
                &config.scope.chat_id,
                config.scope.conversation_id_or_chat_id(),
                config.privacy_policy.disclosure_flags(),
                config.profile,
                runtime.capabilities.inspection.visible,
                runtime
                    .capabilities
                    .governed_state
                    .procedural_recall
                    .visible,
                &request.filter,
                request.view,
            ))?,
        )?;
        let cursor = request
            .cursor
            .as_deref()
            .map(|value| {
                let cursor: Cursor = serde_json::from_slice(&key.open_graph_cursor(value)?)
                    .map_err(|_| invalid_cursor())?;
                if cursor.binding != binding || now < cursor.as_of || now >= cursor.expires_at {
                    return Err(invalid_cursor());
                }
                Ok(cursor)
            })
            .transpose()?;
        let as_of = cursor.as_ref().map_or(now, |cursor| cursor.as_of);
        Ok(Self {
            key,
            request,
            cursor,
            binding,
            as_of,
        })
    }

    pub(super) fn include_procedures(&self) -> bool {
        accepts(
            &self.request.filter.node_kinds,
            &MemoryGraphNodeKind::Procedure,
        )
    }

    fn report(&self, availability: Availability) -> MemoryGraphListReport {
        MemoryGraphListReport {
            nodes: vec![],
            edges: vec![],
            backlinks: vec![],
            next_cursor: None,
            total_visible_nodes: Some(0),
            graph_state: MemoryGraphReadState::Empty,
            as_of: self.as_of,
            procedural_availability: availability,
            view: self.request.view,
        }
    }

    pub(super) fn empty(&self, availability: Availability) -> Result<MemoryGraphListReport> {
        if self.cursor.is_some() {
            return Err(Error::conflict(STAGE, "graph changed; restart pagination"));
        }
        Ok(self.report(availability))
    }

    pub(super) fn damaged(&self, availability: Availability) -> Result<MemoryGraphListReport> {
        let mut report = self.report(availability);
        report.total_visible_nodes = None;
        report.graph_state = MemoryGraphReadState::MaintenanceRequired {
            incident_token: self.key.graph_tag(b"incident", self.binding.as_bytes())?,
            code: "graph_integrity_failure".into(),
        };
        Ok(report)
    }

    fn id(&self, domain: &[u8], id: &str) -> Result<String> {
        self.key.graph_tag(domain, &encode(&(&self.binding, id))?)
    }

    pub(super) fn project(
        &self,
        graph: &LoadedMemoryGraphClosure,
        eligible: BTreeMap<String, EligibleNodeDisplay>,
        availability: Availability,
        budget: &Budget<'_>,
    ) -> Result<MemoryGraphListReport> {
        let filter = &self.request.filter;
        let admitted = |node: &MemoryGraphNode| {
            eligible.contains_key(&node.node_id)
                && node.kind != MemoryGraphNodeKind::SoulArtifact
                && (node.kind != MemoryGraphNodeKind::Procedure
                    || availability == Some(ProceduralLearningReadAvailabilityV1::Ready))
        };
        let hidden_nodes = graph
            .nodes
            .iter()
            .filter(|node| !admitted(node))
            .map(|node| &node.node_id)
            .collect::<BTreeSet<_>>();
        // Edge-only evidence is legal. An endpoint grant must not expose
        // evidence whose other graph owners are hidden. Compare physical
        // references before canonical grouping, never their opaque aliases.
        let hidden_sources = graph
            .nodes
            .iter()
            .filter(|node| hidden_nodes.contains(&node.node_id))
            .flat_map(|node| node.evidence_refs.iter())
            .chain(
                graph
                    .edges
                    .iter()
                    .filter(|edge| {
                        hidden_nodes.contains(&edge.from_node_id)
                            || hidden_nodes.contains(&edge.to_node_id)
                    })
                    .flat_map(|edge| edge.evidence_refs.iter()),
            )
            .collect::<BTreeSet<_>>();
        let mut nodes = BTreeMap::new();
        let mut ids = BTreeMap::new();
        for node in &graph.nodes {
            let Some(display) = eligible.get(&node.node_id) else {
                continue;
            };
            let plane = &display.owner_plane;
            if !accepts(&filter.node_kinds, &node.kind)
                || !accepts(&filter.owner_planes, plane)
                || hidden_nodes.contains(&node.node_id)
            {
                continue;
            }
            let evidence_refs = refs(&node.evidence_refs, &hidden_sources);
            let supporting_citation_count = u32::try_from(evidence_refs.len()).unwrap_or(u32::MAX);
            let (display_label, canonical_entities, updated_at) = match &display.source {
                EligibleNodeSource::LongTerm {
                    topic,
                    canonical_entities,
                    updated_at,
                } => {
                    let label =
                        sanitize_public_graph_display_label(topic, MAX_GRAPH_DISPLAY_LABEL_CHARS);
                    let mut entities = Vec::new();
                    for entity in canonical_entities {
                        if entity
                            .evidence_refs
                            .iter()
                            .all(|ev| hidden_sources.contains(&ev.source_ref))
                        {
                            continue;
                        }
                        if let Some(clean) = entity.display_label.as_deref().and_then(|value| {
                            sanitize_public_graph_display_label(
                                value,
                                MAX_GRAPH_CANONICAL_ENTITY_CHARS,
                            )
                        }) {
                            if !entities.contains(&clean) {
                                entities.push(clean);
                                if entities.len() >= MAX_GRAPH_CANONICAL_ENTITIES_PER_NODE {
                                    break;
                                }
                            }
                        }
                    }
                    (label, entities, Some(*updated_at))
                }
                EligibleNodeSource::EvidenceDocument(summary) => {
                    let label = if summary.projection_content_allowed {
                        summary
                            .logical_document_id
                            .as_deref()
                            .and_then(|value| {
                                sanitize_public_graph_display_label(
                                    value,
                                    MAX_GRAPH_DISPLAY_LABEL_CHARS,
                                )
                            })
                            .or_else(|| {
                                summary.collection_id.as_deref().and_then(|value| {
                                    sanitize_public_graph_display_label(
                                        value,
                                        MAX_GRAPH_DISPLAY_LABEL_CHARS,
                                    )
                                })
                            })
                    } else {
                        None
                    };
                    (label, Vec::new(), Some(summary.updated_at))
                }
            };
            if let Some(needle) = filter.entity_filter.as_deref() {
                let matched = display_label
                    .as_deref()
                    .is_some_and(|label| label.to_lowercase().contains(needle))
                    || canonical_entities
                        .iter()
                        .any(|entity| entity.to_lowercase().contains(needle));
                if !matched {
                    continue;
                }
            }
            let id = self.id(b"node", &node.node_id)?;
            ids.insert(&node.node_id, id.clone());
            nodes.insert(
                id.clone(),
                MemoryGraphPageNode {
                    node_id: id,
                    kind: node.kind,
                    owner_plane: *plane,
                    evidence_refs,
                    display_label,
                    canonical_entities,
                    supporting_citation_count,
                    updated_at,
                },
            );
        }
        if nodes.is_empty() {
            return self.empty(availability);
        }
        let bound_sources = graph
            .backlinks
            .iter()
            .map(|link| &link.source_id)
            .collect::<BTreeSet<_>>();
        let mut edges = BTreeMap::<String, Vec<MemoryGraphPageEdge>>::new();
        for edge in &graph.edges {
            let (Some(from), Some(to)) = (ids.get(&edge.from_node_id), ids.get(&edge.to_node_id))
            else {
                continue;
            };
            let validity = &edge.validity;
            let active = validity.valid_from <= self.as_of
                && validity.valid_until.is_none_or(|end| self.as_of < end)
                && validity.superseded_by.is_none();
            if !accepts(&filter.edge_kinds, &edge.kind) || (filter.active_edges_only && !active) {
                continue;
            }
            let evidence_refs = edge
                .evidence_refs
                .iter()
                .filter(|id| bound_sources.contains(id) && !hidden_sources.contains(id))
                .map(|id| canonical_recall_evidence_group(id))
                .filter(|id| !id.is_empty())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if evidence_refs.is_empty() {
                continue;
            }
            let item = MemoryGraphPageEdge {
                edge_id: self.id(b"edge", &edge.edge_id)?,
                from_node_id: from.clone(),
                to_node_id: to.clone(),
                kind: edge.kind,
                active,
                cross_page_endpoint: false,
                evidence_refs,
            };
            edges.entry(from.min(to).clone()).or_default().push(item);
        }
        for list in edges.values_mut() {
            list.sort_by(|a, b| a.edge_id.cmp(&b.edge_id));
        }
        let mut remaining = graph
            .backlinks
            .iter()
            .map(|link| canonical_recall_evidence_group(&link.source_id))
            .collect::<BTreeSet<_>>();
        let mut backlinks = BTreeMap::<String, Vec<MemoryGraphPageBacklink>>::new();
        for (id, node) in &nodes {
            let sources = node.evidence_refs.iter().chain(
                edges
                    .get(id)
                    .into_iter()
                    .flatten()
                    .flat_map(|edge| edge.evidence_refs.iter()),
            );
            for source in sources {
                if remaining.remove(source) {
                    backlinks
                        .entry(id.clone())
                        .or_default()
                        .push(MemoryGraphPageBacklink {
                            source_kind: MemoryGraphPublicSourceKind::Evidence,
                            source_id: source.clone(),
                        });
                }
            }
        }
        let visible = encode(&(&nodes, &edges, &backlinks, availability))?;
        if visible.len() as u64 > budget.report.store_working_set.max_staging_bytes {
            return Err(budget_exceeded());
        }
        budget.projection_bytes.set(visible.len());
        let view_revision = self.key.graph_tag(b"view", &visible)?;
        let snapshot = self.key.graph_tag(
            b"snapshot",
            &encode(&(
                &view_revision,
                &graph.manifest.dependency_digest,
                self.as_of,
            ))?,
        )?;
        if let Some(cursor) = &self.cursor {
            if cursor.snapshot != snapshot {
                return Err(Error::conflict(STAGE, "graph changed; restart pagination"));
            }
            if !nodes.contains_key(&cursor.after) {
                return Err(invalid_cursor());
            }
        }
        let limits = budget.report.graph_expansion_budget;
        let limit = self.request.limit.min(
            budget
                .report
                .transcript_governance_budget
                .query_budget()
                .result_page_size,
        );
        let mut report = self.report(availability);
        report.graph_state = MemoryGraphReadState::Ready { view_revision };
        report.total_visible_nodes = Some(nodes.len());
        let candidates = nodes
            .into_iter()
            .filter(|(id, _)| self.cursor.as_ref().is_none_or(|c| id > &c.after));
        let mut more = false;
        for (id, node) in candidates {
            let unit_edges = edges.remove(&id).unwrap_or_default();
            let unit_links = backlinks.remove(&id).unwrap_or_default();
            if report.nodes.len() >= limit
                || report.edges.len() + unit_edges.len() > limits.max_graph_edges_loaded
                || report.backlinks.len() + unit_links.len() > limits.max_backlinks_loaded
            {
                more = true;
                break;
            }
            report.nodes.push(node);
            report.edges.extend(unit_edges);
            report.backlinks.extend(unit_links);
        }
        // Keep a node and all objects it owns together, including the final
        // serialized cursor and the cross-page flags in the byte admission.
        loop {
            budget.checkpoint()?;
            let Some(last) = report.nodes.last() else {
                return Err(budget_exceeded());
            };
            let end = &last.node_id;
            if more {
                report.next_cursor = Some(self.key.graph_cursor(&encode(&Cursor {
                    binding: self.binding.clone(),
                    snapshot: snapshot.clone(),
                    after: end.clone(),
                    as_of: self.as_of,
                    expires_at: self.as_of.saturating_add(900),
                })?)?);
            }
            for edge in &mut report.edges {
                edge.cross_page_endpoint = edge.from_node_id > *end || edge.to_node_id > *end;
            }
            if encode(&report)?.len() <= budget.response_limit() {
                return Ok(report);
            }
            let removed = report.nodes.pop().ok_or_else(budget_exceeded)?;
            report
                .edges
                .retain(|edge| (&edge.from_node_id).min(&edge.to_node_id) != &removed.node_id);
            report.backlinks.retain(|link| {
                report
                    .nodes
                    .iter()
                    .any(|n| n.evidence_refs.contains(&link.source_id))
                    || report
                        .edges
                        .iter()
                        .any(|e| e.evidence_refs.contains(&link.source_id))
            });
            more = true;
        }
    }
}
