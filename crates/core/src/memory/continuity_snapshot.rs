//! Subject-bound continuity payloads for internal Soul recovery.
#![allow(clippy::too_many_arguments)]

use crate::compact_runtime::digest::DeterministicSha256;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

#[cfg(test)]
use super::LongTermMemoryStore;
use super::{
    plan_governed_shared_memory_in_space, select_relationship_portfolio_targets,
    select_relationship_topology_targets, CoreRevisionLedger, ExecutionState, LongTermMemoryDraft,
    LongTermMemoryEntry, LongTermMemoryKind, LongTermMemoryReadStore, RelationshipConstitution,
    RelationshipPortfolio, RelationshipPortfolioSelectorInput, RelationshipSelectionTarget,
    RelationshipSelectorInput, RelationshipTopology, ScopedRecordStore, SelfAuthoredCore,
    SelfContinuity, SelfModel, SessionSummaryStore, SharedFactWriteGovernanceContext,
    SharedMemoryWriteOutcome, SharedMemoryWriteSource,
};

const CONTINUITY_SNAPSHOT_VERSION: u32 = 6;
#[cfg(test)]
const BOOTSTRAP_MAX_FACTS: usize = 16;
#[cfg(test)]
const FULL_RESTORE_MAX_FACTS: usize = 48;
const PERSONALITY_GOVERNANCE_ACTIVE_WINDOW_SECS: u64 = 7 * 86_400;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ContinuitySnapshotMode {
    Bootstrap,
    FullRestore,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContinuitySnapshotImportMode {
    BootstrapImport,
    FullRestore,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuitySnapshotManifest {
    #[serde(default)]
    pub content_fingerprint: String,
    #[serde(default)]
    pub long_term_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub long_term_kind_counts: Vec<ContinuitySnapshotKindCount>,
    #[serde(default)]
    pub includes_summary: bool,
    #[serde(default)]
    pub includes_self_model: bool,
    #[serde(default)]
    pub includes_self_authored_core: bool,
    #[serde(default)]
    pub includes_core_revision_ledger: bool,
    #[serde(default)]
    pub includes_self_continuity: bool,
    #[serde(default)]
    pub includes_relationship_portfolio: bool,
    #[serde(default)]
    pub includes_relationship_constitution: bool,
    #[serde(default)]
    pub includes_execution_state: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_scope_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuitySnapshotKindCount {
    pub kind: LongTermMemoryKind,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuitySnapshot {
    pub version: u32,
    pub exported_at: u64,
    pub mode: ContinuitySnapshotMode,
    pub memory_space_id: String,
    pub chat_id: String,
    pub subject_id: String,
    pub manifest: ContinuitySnapshotManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_message_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub long_term_memory: Vec<LongTermMemoryEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_model: Option<SelfModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_authored_core: Option<SelfAuthoredCore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_revision_ledger: Option<CoreRevisionLedger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_continuity: Option<SelfContinuity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_portfolio: Option<RelationshipPortfolio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_constitution: Option<RelationshipConstitution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_state: Option<ExecutionState>,
}

#[cfg(test)]
pub(crate) struct ContinuitySnapshotExportContext<'a> {
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub execution_state_store: &'a dyn ScopedRecordStore<ExecutionState>,
    pub self_model_store: &'a dyn ScopedRecordStore<SelfModel>,
    pub self_authored_core_store: &'a dyn ScopedRecordStore<SelfAuthoredCore>,
    pub core_revision_ledger_store: &'a dyn ScopedRecordStore<CoreRevisionLedger>,
    pub self_continuity_store: &'a dyn ScopedRecordStore<SelfContinuity>,
    pub relationship_constitution_store: &'a dyn ScopedRecordStore<RelationshipConstitution>,
    pub relationship_portfolio_store: &'a dyn ScopedRecordStore<RelationshipPortfolio>,
    pub relationship_topology_store: &'a dyn ScopedRecordStore<RelationshipTopology>,
}

pub struct ContinuitySnapshotImportContext<'a> {
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub execution_state_store: &'a dyn ScopedRecordStore<ExecutionState>,
    pub self_model_store: &'a dyn ScopedRecordStore<SelfModel>,
    pub self_authored_core_store: &'a dyn ScopedRecordStore<SelfAuthoredCore>,
    pub core_revision_ledger_store: &'a dyn ScopedRecordStore<CoreRevisionLedger>,
    pub self_continuity_store: &'a dyn ScopedRecordStore<SelfContinuity>,
    pub relationship_constitution_store: &'a dyn ScopedRecordStore<RelationshipConstitution>,
    pub relationship_portfolio_store: &'a dyn ScopedRecordStore<RelationshipPortfolio>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuitySnapshotImportOutcome {
    pub long_term_imported: usize,
    #[serde(default)]
    pub manifest: ContinuitySnapshotManifest,
    pub summary_restored: bool,
    pub self_model_restored: bool,
    pub self_authored_core_restored: bool,
    pub core_revision_ledger_restored: bool,
    pub self_continuity_restored: bool,
    pub relationship_constitution_restored: bool,
    pub relationship_portfolio_restored: bool,
    pub execution_state_restored: bool,
    #[serde(default)]
    pub long_term_write_outcome: SharedMemoryWriteOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ContinuitySnapshotImportDecision>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuitySnapshotImportDecision {
    pub layer: String,
    pub action: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuitySnapshotPlannedWrite<T> {
    pub key: String,
    pub observed: Option<T>,
    pub next: T,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuitySnapshotSummaryWrite {
    pub chat_id: String,
    pub observed: Option<(String, usize)>,
    pub summary: String,
    pub message_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContinuitySnapshotImportWriteSet {
    pub summary: Option<ContinuitySnapshotSummaryWrite>,
    pub self_model: Option<ContinuitySnapshotPlannedWrite<SelfModel>>,
    pub self_authored_core: Option<ContinuitySnapshotPlannedWrite<SelfAuthoredCore>>,
    pub core_revision_ledger: Option<ContinuitySnapshotPlannedWrite<CoreRevisionLedger>>,
    pub self_continuity: Option<ContinuitySnapshotPlannedWrite<SelfContinuity>>,
    pub relationship_constitution: Option<ContinuitySnapshotPlannedWrite<RelationshipConstitution>>,
    pub relationship_portfolio: Option<ContinuitySnapshotPlannedWrite<RelationshipPortfolio>>,
    pub execution_state: Option<ContinuitySnapshotPlannedWrite<ExecutionState>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContinuitySnapshotImportPlan {
    pub outcome: ContinuitySnapshotImportOutcome,
    pub accepted_long_term_drafts: Vec<LongTermMemoryDraft>,
    pub accepted_long_term_entries: Vec<LongTermMemoryEntry>,
    pub writes: ContinuitySnapshotImportWriteSet,
}

pub fn coalesce_continuity_snapshot_import_plans(plans: &mut [ContinuitySnapshotImportPlan]) {
    macro_rules! retain_newest {
        ($field:ident, $outcome_field:ident, $rank:expr) => {{
            let mut winners = BTreeMap::<String, (u64, usize)>::new();
            for (index, plan) in plans.iter().enumerate() {
                if let Some(write) = plan.writes.$field.as_ref() {
                    let rank = $rank(write);
                    if winners
                        .get(&write.key)
                        .is_none_or(|(winner_rank, _)| rank >= *winner_rank)
                    {
                        winners.insert(write.key.clone(), (rank, index));
                    }
                }
            }
            for (index, plan) in plans.iter_mut().enumerate() {
                let should_remove = plan.writes.$field.as_ref().is_some_and(|write| {
                    winners
                        .get(&write.key)
                        .is_some_and(|(_, winner_index)| *winner_index != index)
                });
                if should_remove {
                    plan.writes.$field = None;
                    plan.outcome.$outcome_field = false;
                    plan.outcome.decisions.push(import_decision(
                        stringify!($field),
                        "superseded",
                        "a newer snapshot in the same recovery bundle owns this layer key",
                    ));
                }
            }
        }};
    }

    let mut summary_winners = BTreeMap::<String, (usize, usize)>::new();
    for (index, plan) in plans.iter().enumerate() {
        if let Some(write) = plan.writes.summary.as_ref() {
            if summary_winners
                .get(&write.chat_id)
                .is_none_or(|(winner_count, _)| write.message_count >= *winner_count)
            {
                summary_winners.insert(write.chat_id.clone(), (write.message_count, index));
            }
        }
    }
    for (index, plan) in plans.iter_mut().enumerate() {
        let should_remove = plan.writes.summary.as_ref().is_some_and(|write| {
            summary_winners
                .get(&write.chat_id)
                .is_some_and(|(_, winner_index)| *winner_index != index)
        });
        if should_remove {
            plan.writes.summary = None;
            plan.outcome.summary_restored = false;
            plan.outcome.decisions.push(import_decision(
                "session_summary",
                "superseded",
                "a summary with at least as much evidence owns this chat in the recovery bundle",
            ));
        }
    }

    retain_newest!(
        self_model,
        self_model_restored,
        |write: &ContinuitySnapshotPlannedWrite<SelfModel>| write.next.updated_at
    );
    retain_newest!(
        self_authored_core,
        self_authored_core_restored,
        |write: &ContinuitySnapshotPlannedWrite<SelfAuthoredCore>| write.next.updated_at
    );
    retain_newest!(
        core_revision_ledger,
        core_revision_ledger_restored,
        |write: &ContinuitySnapshotPlannedWrite<CoreRevisionLedger>| write.next.updated_at
    );
    retain_newest!(
        self_continuity,
        self_continuity_restored,
        |write: &ContinuitySnapshotPlannedWrite<SelfContinuity>| write.next.updated_at
    );
    retain_newest!(
        relationship_constitution,
        relationship_constitution_restored,
        |write: &ContinuitySnapshotPlannedWrite<RelationshipConstitution>| write.next.updated_at
    );
    retain_newest!(
        relationship_portfolio,
        relationship_portfolio_restored,
        |write: &ContinuitySnapshotPlannedWrite<RelationshipPortfolio>| write.next.updated_at
    );
    retain_newest!(
        execution_state,
        execution_state_restored,
        |write: &ContinuitySnapshotPlannedWrite<ExecutionState>| write.next.updated_at
    );
}

#[cfg(test)]
pub(crate) fn export_continuity_snapshot(
    ctx: ContinuitySnapshotExportContext<'_>,
    memory_space_id: &str,
    subject_id: &str,
    chat_id: &str,
    mode: ContinuitySnapshotMode,
    exported_at: u64,
) -> Result<ContinuitySnapshot> {
    if memory_space_id.is_empty() || memory_space_id != memory_space_id.trim() {
        return Err(Error::config(
            "continuity_snapshot_scope_binding",
            "memory_space_id must be a canonical non-empty value",
        ));
    }
    if subject_id.is_empty() || subject_id != subject_id.trim() {
        return Err(Error::config(
            "continuity_snapshot_subject_binding",
            "subject_id must be a canonical non-empty value",
        ));
    }
    let (summary_text, summary_message_count) = ctx
        .session_summary_store
        .get_with_count(chat_id)?
        .map_or((None, None), |(summary, count)| {
            let summary = (!summary.trim().is_empty()).then_some(summary);
            let count = summary.as_ref().map(|_| count);
            (summary, count)
        });
    let self_model = ctx.self_model_store.get(subject_id)?;
    let self_authored_core = ctx.self_authored_core_store.get(subject_id)?;
    let core_revision_ledger = ctx.core_revision_ledger_store.get(subject_id)?;
    let self_continuity = ctx.self_continuity_store.get(subject_id)?;
    let relationship_portfolio = ctx.relationship_portfolio_store.get(subject_id)?;
    let relationship_topology = ctx.relationship_topology_store.get(subject_id)?;
    let relationship_scope_id = select_snapshot_relationship_scope_id(
        chat_id,
        self_continuity.as_ref(),
        relationship_portfolio.as_ref(),
        relationship_topology.as_ref(),
    );
    let relationship_constitution = relationship_scope_id
        .as_deref()
        .map(|scope_id| ctx.relationship_constitution_store.get(scope_id))
        .transpose()?
        .flatten();
    let execution_state = ctx.execution_state_store.get(chat_id)?;
    let long_term_memory = select_snapshot_long_term_memory(
        ctx.long_term_memory_store.list(FULL_RESTORE_MAX_FACTS)?,
        chat_id,
        mode,
    );
    let mut snapshot = ContinuitySnapshot {
        version: CONTINUITY_SNAPSHOT_VERSION,
        exported_at,
        mode,
        memory_space_id: memory_space_id.to_string(),
        chat_id: chat_id.to_string(),
        subject_id: subject_id.to_string(),
        manifest: ContinuitySnapshotManifest::default(),
        summary_text,
        summary_message_count,
        long_term_memory,
        self_model,
        self_authored_core,
        core_revision_ledger,
        self_continuity,
        relationship_constitution,
        relationship_portfolio,
        execution_state: matches!(mode, ContinuitySnapshotMode::FullRestore)
            .then_some(execution_state)
            .flatten(),
    };
    snapshot.manifest = build_snapshot_manifest(&snapshot, relationship_scope_id.as_deref());
    Ok(snapshot)
}

pub fn plan_continuity_snapshot_import(
    ctx: ContinuitySnapshotImportContext<'_>,
    target_chat_id: &str,
    snapshot: &ContinuitySnapshot,
    mode: ContinuitySnapshotImportMode,
    governance_context: SharedFactWriteGovernanceContext,
) -> Result<ContinuitySnapshotImportPlan> {
    validate_snapshot_scope_binding(snapshot, target_chat_id, &governance_context)?;
    let manifest = snapshot_manifest(snapshot);
    let target_subject_id = snapshot.subject_id.as_str();
    let selected = select_import_long_term_memory(snapshot, target_chat_id, mode);
    let drafts = selected
        .iter()
        .map(long_term_entry_to_draft)
        .collect::<Vec<_>>();
    let mut long_term_plan = if drafts.is_empty() {
        super::SharedMemoryWritePlan {
            outcome: SharedMemoryWriteOutcome {
                memory_space_id: governance_context.memory_space_id.clone(),
                owner_layer: "memory_space".to_string(),
                origin_subject_id: Some(governance_context.origin_subject_id.clone()),
                actor_subject_id: Some(governance_context.actor_subject_id.clone()),
                target_subject_id: governance_context.target_subject_id.clone(),
                relationship_id: governance_context.relationship_id.clone(),
                requested_visibility: governance_context.requested_visibility.clone(),
                source: SharedMemoryWriteSource::SnapshotImport,
                ..SharedMemoryWriteOutcome::default()
            },
            ..super::SharedMemoryWritePlan::default()
        }
    } else {
        plan_governed_shared_memory_in_space(
            ctx.long_term_memory_store,
            &drafts,
            snapshot.exported_at,
            governance_context,
        )?
    };
    long_term_plan.outcome.changed = long_term_plan.accepted_entries.len();
    let long_term_write_outcome = long_term_plan.outcome.clone();

    let mut outcome = ContinuitySnapshotImportOutcome {
        long_term_imported: long_term_write_outcome.changed,
        manifest,
        long_term_write_outcome,
        ..ContinuitySnapshotImportOutcome::default()
    };
    let mut writes = ContinuitySnapshotImportWriteSet::default();
    if outcome.long_term_write_outcome.submitted > 0 {
        outcome.decisions.push(ContinuitySnapshotImportDecision {
            layer: "long_term_memory".to_string(),
            action: if outcome.long_term_imported > 0 {
                "restored".to_string()
            } else if outcome.long_term_write_outcome.rejected > 0 {
                "partially_rejected".to_string()
            } else {
                "accepted_without_change".to_string()
            },
            reason: format!(
                "accepted={}, rejected={}, changed={}",
                outcome.long_term_write_outcome.accepted,
                outcome.long_term_write_outcome.rejected,
                outcome.long_term_write_outcome.changed
            ),
        });
    }
    if let Some(summary_text) = snapshot
        .summary_text
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let local_summary = ctx.session_summary_store.get_with_count(target_chat_id)?;
        let should_restore = match (snapshot.summary_message_count, local_summary.as_ref()) {
            (_, None) => true,
            (Some(snapshot_count), Some((_, local_count))) => snapshot_count >= *local_count,
            (None, Some(_)) => false,
        };
        if should_restore {
            writes.summary = Some(ContinuitySnapshotSummaryWrite {
                chat_id: target_chat_id.to_string(),
                observed: local_summary,
                summary: summary_text.to_string(),
                message_count: snapshot.summary_message_count.unwrap_or(0),
            });
            outcome.summary_restored = true;
            outcome.decisions.push(import_decision(
                "session_summary",
                "restored",
                "snapshot summary is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "session_summary",
                "skipped",
                "local session summary is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "session_summary",
            "skipped",
            "snapshot did not include a non-empty summary",
        ));
    }
    if let Some(self_model) = snapshot.self_model.as_ref() {
        let observed = ctx.self_model_store.get(target_subject_id)?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= self_model.updated_at);
        if should_restore {
            writes.self_model = Some(ContinuitySnapshotPlannedWrite {
                key: target_subject_id.to_string(),
                observed,
                next: self_model.clone(),
            });
            outcome.self_model_restored = true;
            outcome.decisions.push(import_decision(
                "self_model",
                "restored",
                "snapshot self_model is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "self_model",
                "skipped",
                "local self_model is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "self_model",
            "skipped",
            "snapshot did not include self_model",
        ));
    }
    if let Some(self_authored_core) = snapshot.self_authored_core.as_ref() {
        let observed = ctx.self_authored_core_store.get(target_subject_id)?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= self_authored_core.updated_at);
        if should_restore {
            writes.self_authored_core = Some(ContinuitySnapshotPlannedWrite {
                key: target_subject_id.to_string(),
                observed,
                next: self_authored_core.clone(),
            });
            outcome.self_authored_core_restored = true;
            outcome.decisions.push(import_decision(
                "self_authored_core",
                "restored",
                "snapshot self_authored_core is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "self_authored_core",
                "skipped",
                "local self_authored_core is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "self_authored_core",
            "skipped",
            "snapshot did not include self_authored_core",
        ));
    }
    if let Some(core_revision_ledger) = snapshot.core_revision_ledger.as_ref() {
        let observed = ctx.core_revision_ledger_store.get(target_subject_id)?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= core_revision_ledger.updated_at);
        if should_restore {
            writes.core_revision_ledger = Some(ContinuitySnapshotPlannedWrite {
                key: target_subject_id.to_string(),
                observed,
                next: core_revision_ledger.clone(),
            });
            outcome.core_revision_ledger_restored = true;
            outcome.decisions.push(import_decision(
                "core_revision_ledger",
                "restored",
                "snapshot core revision ledger is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "core_revision_ledger",
                "skipped",
                "local core revision ledger is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "core_revision_ledger",
            "skipped",
            "snapshot did not include core revision ledger",
        ));
    }
    if let Some(self_continuity) = snapshot.self_continuity.as_ref() {
        let observed = ctx.self_continuity_store.get(target_subject_id)?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= self_continuity.updated_at);
        if should_restore {
            writes.self_continuity = Some(ContinuitySnapshotPlannedWrite {
                key: target_subject_id.to_string(),
                observed,
                next: self_continuity.clone(),
            });
            outcome.self_continuity_restored = true;
            outcome.decisions.push(import_decision(
                "self_continuity",
                "restored",
                "snapshot self_continuity is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "self_continuity",
                "skipped",
                "local self_continuity is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "self_continuity",
            "skipped",
            "snapshot did not include self_continuity",
        ));
    }
    if let Some(relationship_constitution) = snapshot.relationship_constitution.as_ref() {
        let observed = ctx
            .relationship_constitution_store
            .get(relationship_constitution.scope_id.as_str())?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= relationship_constitution.updated_at);
        if should_restore {
            writes.relationship_constitution = Some(ContinuitySnapshotPlannedWrite {
                key: relationship_constitution.scope_id.clone(),
                observed,
                next: relationship_constitution.clone(),
            });
            outcome.relationship_constitution_restored = true;
            outcome.decisions.push(import_decision(
                "relationship_constitution",
                "restored",
                "snapshot relationship constitution is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "relationship_constitution",
                "skipped",
                "local relationship constitution is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "relationship_constitution",
            "skipped",
            "snapshot did not include relationship constitution",
        ));
    }
    if let Some(relationship_portfolio) = snapshot.relationship_portfolio.as_ref() {
        let observed = ctx.relationship_portfolio_store.get(target_subject_id)?;
        let should_restore = observed
            .as_ref()
            .is_none_or(|existing| existing.updated_at <= relationship_portfolio.updated_at);
        if should_restore {
            writes.relationship_portfolio = Some(ContinuitySnapshotPlannedWrite {
                key: target_subject_id.to_string(),
                observed,
                next: relationship_portfolio.clone(),
            });
            outcome.relationship_portfolio_restored = true;
            outcome.decisions.push(import_decision(
                "relationship_portfolio",
                "restored",
                "snapshot relationship portfolio is newer than local state or local state was missing",
            ));
        } else {
            outcome.decisions.push(import_decision(
                "relationship_portfolio",
                "skipped",
                "local relationship portfolio is newer than the snapshot",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "relationship_portfolio",
            "skipped",
            "snapshot did not include relationship portfolio",
        ));
    }
    if matches!(mode, ContinuitySnapshotImportMode::FullRestore) {
        if let Some(execution_state) = snapshot.execution_state.as_ref() {
            let observed = ctx.execution_state_store.get(target_chat_id)?;
            let should_restore = observed
                .as_ref()
                .is_none_or(|existing| existing.updated_at <= execution_state.updated_at);
            if should_restore {
                writes.execution_state = Some(ContinuitySnapshotPlannedWrite {
                    key: target_chat_id.to_string(),
                    observed,
                    next: execution_state.clone(),
                });
                outcome.execution_state_restored = true;
                outcome.decisions.push(import_decision(
                    "execution_state",
                    "restored",
                    "snapshot execution state is newer than local state or local state was missing",
                ));
            } else {
                outcome.decisions.push(import_decision(
                    "execution_state",
                    "skipped",
                    "local execution state is newer than the snapshot",
                ));
            }
        } else {
            outcome.decisions.push(import_decision(
                "execution_state",
                "skipped",
                "snapshot did not include execution_state",
            ));
        }
    } else {
        outcome.decisions.push(import_decision(
            "execution_state",
            "skipped",
            "bootstrap_import does not restore execution_state",
        ));
    }
    Ok(ContinuitySnapshotImportPlan {
        outcome,
        accepted_long_term_drafts: long_term_plan.accepted_drafts,
        accepted_long_term_entries: long_term_plan.accepted_entries,
        writes,
    })
}

fn validate_snapshot_scope_binding(
    snapshot: &ContinuitySnapshot,
    target_chat_id: &str,
    governance_context: &SharedFactWriteGovernanceContext,
) -> Result<()> {
    let mounted_subject_id = governance_context.origin_subject_id.as_str();
    if snapshot.version != CONTINUITY_SNAPSHOT_VERSION
        || governance_context.memory_space_id.is_empty()
        || governance_context.memory_space_id != governance_context.memory_space_id.trim()
        || snapshot.memory_space_id.is_empty()
        || snapshot.memory_space_id != snapshot.memory_space_id.trim()
        || snapshot.memory_space_id != governance_context.memory_space_id
        || mounted_subject_id.is_empty()
        || mounted_subject_id != mounted_subject_id.trim()
        || snapshot.subject_id.is_empty()
        || snapshot.subject_id != snapshot.subject_id.trim()
        || snapshot.subject_id != mounted_subject_id
        || snapshot.chat_id.is_empty()
        || snapshot.chat_id != snapshot.chat_id.trim()
        || target_chat_id.is_empty()
        || target_chat_id != target_chat_id.trim()
        || snapshot.chat_id != target_chat_id
    {
        return Err(Error::config(
            "continuity_snapshot_scope_binding",
            "snapshot memory space, subject and chat must exactly match the mounted recovery scope",
        ));
    }
    if let Some(constitution) = snapshot.relationship_constitution.as_ref() {
        let expected = super::relationship_scope_id(
            mounted_subject_id,
            constitution.channel.as_str(),
            constitution.chat_id.as_str(),
        );
        if constitution.chat_id != snapshot.chat_id
            || constitution.scope_id != expected
            || snapshot.manifest.relationship_scope_id.as_deref()
                != Some(constitution.scope_id.as_str())
        {
            return Err(Error::config(
                "continuity_snapshot_scope_binding",
                "snapshot relationship constitution does not match its exact subject/chat scope",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn import_continuity_snapshot(
    ctx: ContinuitySnapshotImportContext<'_>,
    long_term_memory_write_store: &dyn LongTermMemoryStore,
    target_chat_id: &str,
    snapshot: &ContinuitySnapshot,
    mode: ContinuitySnapshotImportMode,
) -> Result<ContinuitySnapshotImportOutcome> {
    let subject_id = snapshot.subject_id.as_str();
    let plan = plan_continuity_snapshot_import(
        ContinuitySnapshotImportContext {
            long_term_memory_store: ctx.long_term_memory_store,
            session_summary_store: ctx.session_summary_store,
            execution_state_store: ctx.execution_state_store,
            self_model_store: ctx.self_model_store,
            self_authored_core_store: ctx.self_authored_core_store,
            core_revision_ledger_store: ctx.core_revision_ledger_store,
            self_continuity_store: ctx.self_continuity_store,
            relationship_constitution_store: ctx.relationship_constitution_store,
            relationship_portfolio_store: ctx.relationship_portfolio_store,
        },
        target_chat_id,
        snapshot,
        mode,
        SharedFactWriteGovernanceContext::new(
            snapshot.memory_space_id.clone(),
            subject_id,
            subject_id,
            SharedMemoryWriteSource::SnapshotImport,
        ),
    )?;
    if !plan.accepted_long_term_drafts.is_empty() {
        long_term_memory_write_store
            .upsert_many(&plan.accepted_long_term_drafts, snapshot.exported_at)?;
    }
    // Legacy `session_summary` namespace is retired in Store v32 (compaction checkpoints are
    // locally derived and never imported across stores); skip legacy summary writes cleanly.
    let _ = &plan.writes.summary;
    macro_rules! apply_write {
        ($field:ident, $store:expr) => {
            if let Some(write) = plan.writes.$field.as_ref() {
                $store.set(&write.key, &write.next)?;
            }
        };
    }
    apply_write!(self_model, ctx.self_model_store);
    apply_write!(self_authored_core, ctx.self_authored_core_store);
    apply_write!(core_revision_ledger, ctx.core_revision_ledger_store);
    apply_write!(self_continuity, ctx.self_continuity_store);
    apply_write!(
        relationship_constitution,
        ctx.relationship_constitution_store
    );
    apply_write!(relationship_portfolio, ctx.relationship_portfolio_store);
    apply_write!(execution_state, ctx.execution_state_store);
    Ok(plan.outcome)
}

fn import_decision(layer: &str, action: &str, reason: &str) -> ContinuitySnapshotImportDecision {
    ContinuitySnapshotImportDecision {
        layer: layer.to_string(),
        action: action.to_string(),
        reason: reason.to_string(),
    }
}

fn snapshot_manifest(snapshot: &ContinuitySnapshot) -> ContinuitySnapshotManifest {
    if !snapshot.manifest.content_fingerprint.trim().is_empty() {
        snapshot.manifest.clone()
    } else {
        build_snapshot_manifest(
            snapshot,
            snapshot
                .relationship_constitution
                .as_ref()
                .map(|constitution| constitution.scope_id.as_str()),
        )
    }
}

fn build_snapshot_manifest(
    snapshot: &ContinuitySnapshot,
    relationship_scope_id: Option<&str>,
) -> ContinuitySnapshotManifest {
    let mut manifest = ContinuitySnapshotManifest {
        long_term_count: snapshot.long_term_memory.len(),
        long_term_kind_counts: collect_snapshot_kind_counts(&snapshot.long_term_memory),
        includes_summary: snapshot
            .summary_text
            .as_deref()
            .is_some_and(|summary| !summary.trim().is_empty()),
        includes_self_model: snapshot.self_model.is_some(),
        includes_self_authored_core: snapshot.self_authored_core.is_some(),
        includes_core_revision_ledger: snapshot.core_revision_ledger.is_some(),
        includes_self_continuity: snapshot.self_continuity.is_some(),
        includes_relationship_portfolio: snapshot.relationship_portfolio.is_some(),
        includes_relationship_constitution: snapshot.relationship_constitution.is_some(),
        includes_execution_state: snapshot.execution_state.is_some(),
        relationship_scope_id: relationship_scope_id.map(str::to_string),
        ..ContinuitySnapshotManifest::default()
    };
    manifest.content_fingerprint = snapshot_content_fingerprint(snapshot, &manifest);
    manifest
}

fn collect_snapshot_kind_counts(
    entries: &[LongTermMemoryEntry],
) -> Vec<ContinuitySnapshotKindCount> {
    let mut counts = Vec::new();
    for kind in [
        LongTermMemoryKind::Relationship,
        LongTermMemoryKind::Profile,
        LongTermMemoryKind::Preference,
        LongTermMemoryKind::Constraint,
        LongTermMemoryKind::Project,
        LongTermMemoryKind::Fact,
        LongTermMemoryKind::Task,
    ] {
        let count = entries.iter().filter(|entry| entry.kind == kind).count();
        if count == 0 {
            continue;
        }
        counts.push(ContinuitySnapshotKindCount { kind, count });
    }
    counts
}

fn snapshot_content_fingerprint(
    snapshot: &ContinuitySnapshot,
    manifest: &ContinuitySnapshotManifest,
) -> String {
    let mut hasher = DeterministicSha256::with_domain("continuity_snapshot_v1");
    hasher.write_u32(snapshot.version);
    hasher.write_str(match snapshot.mode {
        ContinuitySnapshotMode::Bootstrap => "bootstrap",
        ContinuitySnapshotMode::FullRestore => "full_restore",
    });
    hasher.write_str(&snapshot.chat_id);
    hasher.write_str(&snapshot.subject_id);
    hasher.write_usize(snapshot.long_term_memory.len());
    hasher.write_usize(manifest.long_term_count);
    hasher.write_str(
        manifest
            .relationship_scope_id
            .as_deref()
            .unwrap_or_default(),
    );
    hasher.write_usize(manifest.long_term_kind_counts.len());
    for count in &manifest.long_term_kind_counts {
        hasher.write_str(count.kind.label());
        hasher.write_usize(count.count);
    }
    hasher.write_opt_str(snapshot.summary_text.as_deref().map(str::trim));
    match snapshot.self_model.as_ref() {
        Some(self_model) => {
            hasher.write_bool(true);
            hasher.write_u64(self_model.updated_at);
            hasher.write_str(&self_model.continuity_anchor);
        }
        None => hasher.write_bool(false),
    }
    match snapshot.self_authored_core.as_ref() {
        Some(self_authored_core) => {
            hasher.write_bool(true);
            hasher.write_u64(self_authored_core.updated_at);
            hasher.write_u64(self_authored_core.revision);
        }
        None => hasher.write_bool(false),
    }
    match snapshot.self_continuity.as_ref() {
        Some(self_continuity) => {
            hasher.write_bool(true);
            hasher.write_u64(self_continuity.updated_at);
            hasher.write_str(&self_continuity.current_self_state);
        }
        None => hasher.write_bool(false),
    }
    match snapshot.relationship_portfolio.as_ref() {
        Some(relationship_portfolio) => {
            hasher.write_bool(true);
            hasher.write_u64(relationship_portfolio.updated_at);
            hasher.write_usize(relationship_portfolio.entries.len());
        }
        None => hasher.write_bool(false),
    }
    match snapshot.execution_state.as_ref() {
        Some(execution_state) => {
            hasher.write_bool(true);
            hasher.write_u64(execution_state.updated_at);
            hasher.write_str(&execution_state.goal);
            hasher.write_str(&execution_state.next_action);
        }
        None => hasher.write_bool(false),
    }
    format!("snapshot-{}", hasher.finish_hex32())
}

pub fn select_active_continuity_snapshot_chat_ids(
    requested_subject_id: &str,
    self_continuity_store: &dyn ScopedRecordStore<SelfContinuity>,
    relationship_portfolio_store: &dyn ScopedRecordStore<RelationshipPortfolio>,
    relationship_topology_store: &dyn ScopedRecordStore<RelationshipTopology>,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
    active_window_secs: u64,
    limit: usize,
) -> Vec<String> {
    let continuity = self_continuity_store
        .get(requested_subject_id)
        .ok()
        .flatten();
    let limit = limit.max(1);
    let mut selected = Vec::with_capacity(limit);
    push_unique_chat_id(&mut selected, preferred_chat_id, limit);
    let last_activity = continuity
        .as_ref()
        .map(|continuity| {
            continuity
                .last_user_turn_at
                .max(continuity.last_autonomy_run_at)
                .max(continuity.updated_at)
        })
        .unwrap_or(0);
    let preferred_channel = continuity.as_ref().and_then(|continuity| {
        let channel = continuity.last_user_channel.trim();
        (!channel.is_empty()).then_some(channel)
    });
    let portfolio = relationship_portfolio_store
        .get(requested_subject_id)
        .ok()
        .flatten();
    push_portfolio_chat_ids(
        &mut selected,
        portfolio.as_ref(),
        preferred_chat_id,
        preferred_channel,
        now_secs,
        limit,
    );
    let topology = relationship_topology_store
        .get(requested_subject_id)
        .ok()
        .flatten();
    push_topology_chat_ids(
        &mut selected,
        topology.as_ref(),
        preferred_chat_id,
        preferred_channel,
        now_secs,
        active_window_secs,
        limit,
    );
    let subject_chat_id = continuity.as_ref().and_then(|continuity| {
        let chat_id = continuity.last_user_chat_id.trim();
        (!chat_id.is_empty()).then_some(chat_id)
    });
    let subject_is_active = last_activity == 0
        || now_secs == 0
        || now_secs.saturating_sub(last_activity) <= active_window_secs;
    if subject_is_active {
        push_unique_chat_id(&mut selected, subject_chat_id, limit);
    }
    selected
}

pub fn select_personality_governance_targets(
    self_continuity: Option<&SelfContinuity>,
    relationship_portfolio: Option<&RelationshipPortfolio>,
    relationship_topology: Option<&RelationshipTopology>,
    now_secs: u64,
    max_targets: usize,
) -> Vec<RelationshipSelectionTarget> {
    let max_targets = max_targets.max(1);
    let preferred_chat_id = self_continuity
        .map(|continuity| continuity.last_user_chat_id.trim())
        .filter(|value| !value.is_empty());
    let preferred_channel = self_continuity
        .map(|continuity| continuity.last_user_channel.trim())
        .filter(|value| !value.is_empty());
    let mut selected = Vec::with_capacity(max_targets);
    let mut seen = BTreeSet::new();
    for target in select_relationship_portfolio_targets(
        relationship_portfolio,
        RelationshipPortfolioSelectorInput {
            preferred_chat_id,
            preferred_channel,
            now_secs,
            max_targets,
        },
    ) {
        push_unique_relationship_target(&mut selected, &mut seen, target, max_targets);
    }
    for target in select_relationship_topology_targets(
        relationship_topology,
        RelationshipSelectorInput {
            preferred_chat_id,
            preferred_channel,
            now_secs,
            max_targets,
            active_window_secs: PERSONALITY_GOVERNANCE_ACTIVE_WINDOW_SECS,
            runtime_cooldown_secs: 0,
        },
    ) {
        push_unique_relationship_target(&mut selected, &mut seen, target, max_targets);
    }
    if selected.is_empty() {
        if let Some(target) = preferred_chat_id.and_then(|chat_id| {
            select_chat_anchor_relationship_target(
                chat_id,
                preferred_channel,
                relationship_portfolio,
                relationship_topology,
            )
        }) {
            push_unique_relationship_target(&mut selected, &mut seen, target, max_targets);
        }
    }
    selected
}

#[cfg(test)]
fn select_snapshot_relationship_scope_id(
    chat_id: &str,
    self_continuity: Option<&SelfContinuity>,
    relationship_portfolio: Option<&RelationshipPortfolio>,
    relationship_topology: Option<&RelationshipTopology>,
) -> Option<String> {
    let preferred_channel = self_continuity.and_then(|continuity| {
        (continuity.last_user_chat_id.trim() == chat_id)
            .then_some(continuity.last_user_channel.trim())
            .filter(|value| !value.is_empty())
    });
    select_chat_anchor_relationship_target(
        chat_id,
        preferred_channel,
        relationship_portfolio,
        relationship_topology,
    )
    .map(|target| target.scope_id)
}

fn select_chat_anchor_relationship_target(
    chat_id: &str,
    preferred_channel: Option<&str>,
    relationship_portfolio: Option<&RelationshipPortfolio>,
    relationship_topology: Option<&RelationshipTopology>,
) -> Option<RelationshipSelectionTarget> {
    if let Some(entry) = relationship_portfolio.and_then(|portfolio| {
        portfolio
            .entries
            .iter()
            .filter(|entry| entry.chat_id.trim() == chat_id && entry.is_meaningful())
            .max_by(|left, right| {
                let left_preferred = (preferred_channel == Some(left.channel.trim())) as u8;
                let right_preferred = (preferred_channel == Some(right.channel.trim())) as u8;
                left_preferred
                    .cmp(&right_preferred)
                    .then_with(|| left.priority_score.cmp(&right.priority_score))
                    .then_with(|| left.last_active_at.cmp(&right.last_active_at))
            })
    }) {
        return Some(RelationshipSelectionTarget {
            scope_id: entry.scope_id.clone(),
            channel: entry.channel.clone(),
            chat_id: entry.chat_id.clone(),
            score: entry.priority_score.max(1),
            reason: "continuity_anchor".to_string(),
        });
    }
    relationship_topology.and_then(|topology| {
        topology
            .entries
            .iter()
            .filter(|entry| entry.chat_id.trim() == chat_id && entry.is_meaningful())
            .max_by(|left, right| {
                let left_preferred = (preferred_channel == Some(left.channel.trim())) as u8;
                let right_preferred = (preferred_channel == Some(right.channel.trim())) as u8;
                left_preferred
                    .cmp(&right_preferred)
                    .then_with(|| left.latest_overlay_at().cmp(&right.latest_overlay_at()))
            })
            .map(|entry| RelationshipSelectionTarget {
                scope_id: entry.scope_id.clone(),
                channel: entry.channel.clone(),
                chat_id: entry.chat_id.clone(),
                score: 1,
                reason: "continuity_anchor".to_string(),
            })
    })
}

fn push_unique_relationship_target(
    selected: &mut Vec<RelationshipSelectionTarget>,
    seen: &mut BTreeSet<String>,
    target: RelationshipSelectionTarget,
    limit: usize,
) {
    if selected.len() >= limit || !seen.insert(target.scope_id.clone()) {
        return;
    }
    selected.push(target);
}

fn push_portfolio_chat_ids(
    selected: &mut Vec<String>,
    portfolio: Option<&RelationshipPortfolio>,
    preferred_chat_id: Option<&str>,
    preferred_channel: Option<&str>,
    now_secs: u64,
    limit: usize,
) {
    let Some(portfolio) = portfolio else {
        return;
    };
    let targets = select_relationship_portfolio_targets(
        Some(portfolio),
        RelationshipPortfolioSelectorInput {
            preferred_chat_id,
            preferred_channel,
            now_secs,
            max_targets: limit,
        },
    );
    for target in targets {
        if selected.len() >= limit {
            break;
        }
        push_unique_chat_id(selected, Some(target.chat_id.as_str()), limit);
    }
}

fn push_topology_chat_ids(
    selected: &mut Vec<String>,
    topology: Option<&RelationshipTopology>,
    preferred_chat_id: Option<&str>,
    preferred_channel: Option<&str>,
    now_secs: u64,
    active_window_secs: u64,
    limit: usize,
) {
    let Some(topology) = topology else {
        return;
    };
    let targets = select_relationship_topology_targets(
        Some(topology),
        RelationshipSelectorInput {
            preferred_chat_id,
            preferred_channel,
            now_secs,
            max_targets: limit,
            active_window_secs,
            runtime_cooldown_secs: 0,
        },
    );
    for target in targets {
        if selected.len() >= limit {
            break;
        }
        push_unique_chat_id(selected, Some(target.chat_id.as_str()), limit);
    }
}

fn push_unique_chat_id(selected: &mut Vec<String>, chat_id: Option<&str>, limit: usize) {
    if selected.len() >= limit {
        return;
    }
    let Some(chat_id) = chat_id.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    if selected.iter().any(|existing| existing == chat_id) {
        return;
    }
    selected.push(chat_id.to_string());
}

pub fn render_continuity_snapshot_markdown(snapshot: &ContinuitySnapshot) -> String {
    let manifest = snapshot_manifest(snapshot);
    let mut out = String::with_capacity(2048);
    let _ = writeln!(out, "# Continuity Snapshot");
    let _ = writeln!(out, "- chat_id: {}", snapshot.chat_id);
    if !snapshot.subject_id.trim().is_empty() {
        let _ = writeln!(out, "- subject_id: {}", snapshot.subject_id.trim());
    }
    let _ = writeln!(out, "- mode: {:?}", snapshot.mode);
    let _ = writeln!(out, "- exported_at: {}", snapshot.exported_at);
    let _ = writeln!(out, "- fingerprint: {}", manifest.content_fingerprint);
    if let Some(scope_id) = manifest.relationship_scope_id.as_deref() {
        let _ = writeln!(out, "- relationship_scope_id: {}", scope_id);
    }
    let _ = writeln!(out, "- long_term_count: {}", manifest.long_term_count);
    if !manifest.long_term_kind_counts.is_empty() {
        let kind_counts = manifest
            .long_term_kind_counts
            .iter()
            .map(|count| format!("{}={}", count.kind.label(), count.count))
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(out, "- long_term_kind_counts: {}", kind_counts);
    }
    if let Some(summary) = snapshot.summary_text.as_deref() {
        let _ = writeln!(out, "\n## Session Summary\n{}", summary.trim());
    }
    if let Some(self_model) = snapshot.self_model.as_ref() {
        let _ = writeln!(out, "\n## Self Model");
        if !self_model.continuity_anchor.trim().is_empty() {
            let _ = writeln!(out, "- anchor: {}", self_model.continuity_anchor.trim());
        }
        if !self_model.self_narrative.trim().is_empty() {
            let _ = writeln!(out, "- narrative: {}", self_model.self_narrative.trim());
        }
        if !self_model.relationship_state.trim().is_empty() {
            let _ = writeln!(
                out,
                "- relationship: {}",
                self_model.relationship_state.trim()
            );
        }
    }
    if let Some(self_authored_core) = snapshot.self_authored_core.as_ref() {
        let _ = writeln!(out, "\n## Self-Authored Core");
        let _ = writeln!(out, "- revision: {}", self_authored_core.revision.max(1));
        let _ = writeln!(
            out,
            "- stability_score: {}",
            self_authored_core.stability_score
        );
        if !self_authored_core.identity_anchor.trim().is_empty() {
            let _ = writeln!(
                out,
                "- identity_anchor: {}",
                self_authored_core.identity_anchor.trim()
            );
        }
        if !self_authored_core.non_negotiables.is_empty() {
            let _ = writeln!(
                out,
                "- non_negotiables: {}",
                self_authored_core.non_negotiables.join(" | ")
            );
        }
        if !self_authored_core.priority_constitution.is_empty() {
            let _ = writeln!(
                out,
                "- priority_constitution: {}",
                self_authored_core.priority_constitution.join(" > ")
            );
        }
        if !self_authored_core.boundary_doctrine.trim().is_empty() {
            let _ = writeln!(
                out,
                "- boundary_doctrine: {}",
                self_authored_core.boundary_doctrine.trim()
            );
        }
        if !self_authored_core.change_protocol.trim().is_empty() {
            let _ = writeln!(
                out,
                "- change_protocol: {}",
                self_authored_core.change_protocol.trim()
            );
        }
    }
    if let Some(core_revision_ledger) = snapshot.core_revision_ledger.as_ref() {
        let _ = writeln!(out, "\n## Core Revision Ledger");
        let _ = writeln!(out, "- entries: {}", core_revision_ledger.entries.len());
        if let Some(record) = core_revision_ledger.entries.last() {
            let _ = writeln!(out, "- latest_outcome: {}", record.outcome.label());
            let _ = writeln!(
                out,
                "- latest_reason: {}",
                record.adjudication_reason.trim()
            );
        }
    }
    if let Some(self_continuity) = snapshot.self_continuity.as_ref() {
        let _ = writeln!(out, "\n## Self Continuity");
        if !self_continuity.wake_anchor.trim().is_empty() {
            let _ = writeln!(out, "- wake_anchor: {}", self_continuity.wake_anchor.trim());
        }
        if !self_continuity.current_self_state.trim().is_empty() {
            let _ = writeln!(
                out,
                "- current_self_state: {}",
                self_continuity.current_self_state.trim()
            );
        }
        if !self_continuity.continuity_bridge.trim().is_empty() {
            let _ = writeln!(
                out,
                "- continuity_bridge: {}",
                self_continuity.continuity_bridge.trim()
            );
        }
    }
    if let Some(relationship_portfolio) = snapshot.relationship_portfolio.as_ref() {
        let _ = writeln!(out, "\n## Relationship Portfolio");
        for entry in relationship_portfolio.entries.iter().take(4) {
            let _ = writeln!(
                out,
                "- {}:{} state={} inheritance={} reason={}",
                entry.channel,
                entry.chat_id,
                entry.governance_state.label(),
                entry.inheritance_mode.label(),
                entry.reason.trim()
            );
        }
    }
    if let Some(relationship_constitution) = snapshot.relationship_constitution.as_ref() {
        let _ = writeln!(out, "\n## Relationship Constitution");
        let _ = writeln!(
            out,
            "- scope_id: {}",
            relationship_constitution.scope_id.trim()
        );
        let _ = writeln!(
            out,
            "- governance: {} / inheritance={}",
            relationship_constitution.governance_state.label(),
            relationship_constitution.inheritance_mode.label()
        );
        let _ = writeln!(
            out,
            "- alignment: {}",
            relationship_constitution.alignment.label()
        );
        let _ = writeln!(
            out,
            "- task_scope_ceiling: {}",
            relationship_constitution.task_scope_ceiling.label()
        );
    }
    if !snapshot.long_term_memory.is_empty() {
        let _ = writeln!(out, "\n## Shared Facts");
        for entry in &snapshot.long_term_memory {
            let _ = writeln!(
                out,
                "- [{}:{}] {}",
                entry.kind.label(),
                entry.topic,
                entry.content
            );
        }
    }
    if let Some(execution_state) = snapshot.execution_state.as_ref() {
        let _ = writeln!(out, "\n## Execution State");
        if !execution_state.goal.trim().is_empty() {
            let _ = writeln!(out, "- goal: {}", execution_state.goal.trim());
        }
        if !execution_state.progress.trim().is_empty() {
            let _ = writeln!(out, "- progress: {}", execution_state.progress.trim());
        }
        if !execution_state.next_action.trim().is_empty() {
            let _ = writeln!(out, "- next_action: {}", execution_state.next_action.trim());
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
fn select_snapshot_long_term_memory(
    mut entries: Vec<LongTermMemoryEntry>,
    chat_id: &str,
    mode: ContinuitySnapshotMode,
) -> Vec<LongTermMemoryEntry> {
    entries.retain(|entry| {
        entry
            .source_chat_id
            .as_deref()
            .is_none_or(|source_chat_id| source_chat_id == chat_id)
            || !matches!(entry.source_scope, super::LongTermMemorySourceScope::Chat)
    });
    entries.compact_sort_by(|a, b| {
        snapshot_kind_priority(&b.kind)
            .cmp(&snapshot_kind_priority(&a.kind))
            .then_with(|| b.evidence_count.cmp(&a.evidence_count))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.topic.cmp(&b.topic))
    });
    let limit = match mode {
        ContinuitySnapshotMode::Bootstrap => BOOTSTRAP_MAX_FACTS,
        ContinuitySnapshotMode::FullRestore => FULL_RESTORE_MAX_FACTS,
    };
    if matches!(mode, ContinuitySnapshotMode::Bootstrap) {
        entries.retain(|entry| {
            matches!(
                entry.kind,
                LongTermMemoryKind::Profile
                    | LongTermMemoryKind::Relationship
                    | LongTermMemoryKind::Preference
                    | LongTermMemoryKind::Constraint
                    | LongTermMemoryKind::Project
            )
        });
    }
    entries.truncate(limit);
    entries
}

fn select_import_long_term_memory(
    snapshot: &ContinuitySnapshot,
    target_chat_id: &str,
    mode: ContinuitySnapshotImportMode,
) -> Vec<LongTermMemoryEntry> {
    let mut entries = snapshot.long_term_memory.clone();
    if matches!(mode, ContinuitySnapshotImportMode::BootstrapImport) {
        entries.retain(|entry| {
            matches!(
                entry.kind,
                LongTermMemoryKind::Profile
                    | LongTermMemoryKind::Relationship
                    | LongTermMemoryKind::Preference
                    | LongTermMemoryKind::Constraint
                    | LongTermMemoryKind::Project
            )
        });
    }
    for entry in &mut entries {
        if matches!(entry.source_scope, super::LongTermMemorySourceScope::Chat) {
            entry.source_chat_id = Some(target_chat_id.to_string());
        }
    }
    entries
}

fn long_term_entry_to_draft(entry: &LongTermMemoryEntry) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: entry.kind.clone(),
        topic: entry.topic.clone(),
        content: entry.content.clone(),
        keywords: entry.keywords.clone(),
        privacy: entry.privacy,
        source_chat_id: entry.source_chat_id.clone(),
        source_type: Some(entry.source_type),
        source_scope: Some(entry.source_scope),
        subject_visibility: entry.subject_visibility.clone(),
        provenance: entry.provenance,
        confidence: Some(entry.confidence),
        freshness: Some(entry.freshness),
        stale_hint: Some(entry.stale_hint),
        supporting_citations: entry.supporting_citations.clone(),
        canonical_entities: entry.canonical_entities.clone(),
        evidence_count: Some(entry.evidence_count),
        observed_at: Some(entry.observed_at),
        source_revision: entry.source_revision,
        governed_evidence_refs: Vec::new(),
    }
}

#[cfg(test)]
fn snapshot_kind_priority(kind: &LongTermMemoryKind) -> u8 {
    match kind {
        LongTermMemoryKind::Relationship => 6,
        LongTermMemoryKind::Profile => 5,
        LongTermMemoryKind::Preference => 4,
        LongTermMemoryKind::Constraint => 3,
        LongTermMemoryKind::Project => 2,
        LongTermMemoryKind::Fact => 1,
        LongTermMemoryKind::Task => 0,
    }
}

#[cfg(test)]
mod tests;
