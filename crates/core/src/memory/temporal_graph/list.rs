//! Safe inspection protocol. Stored graph documents are never a wire response.
use super::{MemoryGraphEdgeKind, MemoryGraphNodeKind};
use crate::memory::{GovernedMemoryOwnerPlane, ProceduralLearningReadAvailabilityV1};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGraphInspectView {
    HostUi,
    Operator,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryGraphListFilter {
    pub node_kinds: Vec<MemoryGraphNodeKind>,
    pub edge_kinds: Vec<MemoryGraphEdgeKind>,
    pub owner_planes: Vec<GovernedMemoryOwnerPlane>,
    pub active_edges_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_filter: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphListRequest {
    pub filter: MemoryGraphListFilter,
    pub view: MemoryGraphInspectView,
    pub limit: usize,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryGraphReadState {
    Empty,
    Ready {
        view_revision: String,
    },
    MaintenanceRequired {
        incident_token: String,
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphPageNode {
    pub node_id: String,
    pub kind: MemoryGraphNodeKind,
    pub owner_plane: GovernedMemoryOwnerPlane,
    pub evidence_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canonical_entities: Vec<String>,
    #[serde(default)]
    pub supporting_citation_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphPageEdge {
    pub edge_id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub kind: MemoryGraphEdgeKind,
    pub active: bool,
    pub cross_page_endpoint: bool,
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGraphPublicSourceKind {
    Evidence,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphPageBacklink {
    pub source_kind: MemoryGraphPublicSourceKind,
    pub source_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphListReport {
    pub nodes: Vec<MemoryGraphPageNode>,
    pub edges: Vec<MemoryGraphPageEdge>,
    pub backlinks: Vec<MemoryGraphPageBacklink>,
    pub next_cursor: Option<String>,
    pub total_visible_nodes: Option<usize>,
    pub graph_state: MemoryGraphReadState,
    pub as_of: u64,
    pub procedural_availability: Option<ProceduralLearningReadAvailabilityV1>,
    pub view: MemoryGraphInspectView,
}
