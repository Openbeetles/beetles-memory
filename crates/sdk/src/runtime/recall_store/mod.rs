//! Clean governed recall, index, graph/facet, and evidence repository over `MemoryStorage`.
//!
//! Zero legacy store production imports. Single-snapshot WAL read sessions with request-scoped
//! budget admission, mounted Subject Authority validation, and single-receipt procedural authority.

pub(crate) mod capsule_index;
pub(crate) mod context;
pub(crate) mod context_materialize;
pub(crate) mod evidence_and_bindings;
pub(crate) mod evidence_manifest;
pub(crate) mod facet_post_image;
pub(crate) mod graph_facet;
pub(crate) mod graph_post_image;
pub(crate) mod index;
pub(crate) mod index_archive;
pub(crate) mod long_term;
pub(crate) mod manifests;
pub(crate) mod procedural;
pub(crate) mod procedural_receipts;
pub(crate) mod procedural_semantic;
pub(crate) mod procedural_sources;
pub(crate) mod runtime_skills;
pub(crate) mod verify;
pub(crate) mod verify_closures;
pub(crate) mod view;
pub(crate) mod view_traits;
pub(crate) mod view_transcript;

#[cfg(test)]
mod tests;

use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::authorization::SubjectAuthorityRoot;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::runtime::subject_authority_store::validate_mounted_authority_in_snapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::MemoryStorage;

pub(crate) use context::RecallReadContext;
pub(crate) use view::RecallReadView;

pub(crate) const LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE: &str =
    "long_term_version_scope_manifests";
pub(crate) const LONG_TERM_HEAD_MANIFEST_NAMESPACE: &str = "long_term_head_manifests";
pub(crate) const LONG_TERM_VERSION_MATERIAL_NAMESPACE: &str = "long_term_version_materials";
pub(crate) const RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE: &str = "runtime_skill_scope_manifests";
pub(crate) const RUNTIME_SKILL_RECORD_NAMESPACE: &str = "runtime_skill_records";
pub(crate) const AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE: &str =
    "agent_tool_experience_scope_manifests";
pub(crate) const AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE: &str = "agent_tool_experience_owner_heads";
pub(crate) const AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE: &str =
    "agent_tool_experience_revision_materials";
pub(crate) const PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE: &str = "procedural_subject_validity_roots";
pub(crate) const PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE: &str =
    "procedural_subject_initializations";
pub(crate) const PROCEDURAL_PRODUCER_BINDING_NAMESPACE: &str = "procedural_producer_bindings";
pub(crate) const PROCEDURAL_PRODUCER_HEAD_NAMESPACE: &str = "procedural_producer_heads";
pub(crate) const PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE: &str =
    "procedural_feedback_scope_indexes";
pub(crate) const PROCEDURAL_FEEDBACK_JOB_NAMESPACE: &str = "procedural_feedback_jobs";
pub(crate) const PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE: &str =
    "procedural_feedback_application_ledgers";
pub(crate) const PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE: &str = "procedural_source_dependents";
pub(crate) const PERCEPTION_EPISODE_NAMESPACE: &str = "perception_episodes";
pub(crate) const PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE: &str = "perception_episode_tombstones";

/// Exact accounting of all JSON and blob reads observed inside a recall snapshot session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RecallReadMetrics {
    pub json_doc_count: usize,
    pub blob_count: usize,
    pub entry_count: usize,
    pub json_bytes: usize,
    pub blob_bytes: usize,
}

impl RecallReadMetrics {
    pub(crate) fn checked_add(self, rhs: Self, stage: &'static str) -> Result<Self> {
        Ok(Self {
            json_doc_count: self
                .json_doc_count
                .checked_add(rhs.json_doc_count)
                .ok_or_else(|| Error::config(stage, "JSON count overflow"))?,
            blob_count: self
                .blob_count
                .checked_add(rhs.blob_count)
                .ok_or_else(|| Error::config(stage, "blob count overflow"))?,
            entry_count: self
                .entry_count
                .checked_add(rhs.entry_count)
                .ok_or_else(|| Error::config(stage, "entry count overflow"))?,
            json_bytes: self
                .json_bytes
                .checked_add(rhs.json_bytes)
                .ok_or_else(|| Error::config(stage, "JSON byte count overflow"))?,
            blob_bytes: self
                .blob_bytes
                .checked_add(rhs.blob_bytes)
                .ok_or_else(|| Error::config(stage, "blob byte count overflow"))?,
        })
    }
}

/// Output of a single-snapshot recall read session.
pub(crate) struct RecallReadSessionOutcome<T> {
    pub value: T,
    pub metrics: RecallReadMetrics,
    pub view: RecallReadView,
    pub state_digest: String,
    pub event_count: u64,
    pub read_set_exact: bool,
}

/// Domain repository coordinating bounded point-in-time recall reads, index closure,
/// governed evidence exact reads, and recall-domain maintenance verification.
#[derive(Clone)]
pub(crate) struct RecallStore {
    storage: MemoryStorage,
}

impl RecallStore {
    pub(crate) fn new(storage: MemoryStorage) -> Self {
        Self { storage }
    }

    pub(crate) fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    pub(crate) fn with_read_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        expected_authority: Option<&SubjectAuthorityRoot>,
        f: impl FnOnce(&mut RecallReadContext<'_>) -> Result<T>,
    ) -> Result<RecallReadSessionOutcome<T>> {
        self.run_session(runtime_budget, expected_authority, false, f)
    }

    pub(crate) fn with_catalog_read_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        expected_authority: Option<&SubjectAuthorityRoot>,
        f: impl FnOnce(&mut RecallReadContext<'_>) -> Result<T>,
    ) -> Result<RecallReadSessionOutcome<T>> {
        self.run_session(runtime_budget, expected_authority, true, f)
    }

    fn run_session<T>(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        expected_authority: Option<&SubjectAuthorityRoot>,
        catalog_mode: bool,
        f: impl FnOnce(&mut RecallReadContext<'_>) -> Result<T>,
    ) -> Result<RecallReadSessionOutcome<T>> {
        let stage = if catalog_mode {
            "long_term_catalog_read"
        } else {
            "recall_read_session_admission"
        };
        self.validate_request_budget(runtime_budget, stage)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        self.storage.with_snapshot(|snap| {
            if let Some(authority) = expected_authority {
                validate_mounted_authority_in_snapshot(snap, authority)?;
            }
            let mut ctx = if catalog_mode {
                RecallReadContext::new_catalog(&self.storage, snap, capacity)
            } else {
                RecallReadContext::new(&self.storage, snap, capacity)
            };
            let value = f(&mut ctx)?;
            let (state_digest, event_count, read_set_exact) =
                ctx.compute_session_receipt_fields()?;
            let view = ctx.take_materialized_view();
            let metrics = ctx.finish()?;
            Ok(RecallReadSessionOutcome {
                value,
                metrics,
                view,
                state_digest,
                event_count,
                read_set_exact,
            })
        })
    }

    pub(crate) fn validate_request_budget(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        stage: &'static str,
    ) -> Result<()> {
        runtime_budget.validate_for_admission(current_unix_secs())?;
        let authority = self.storage.runtime_budget_authority();
        let active_report =
            crate::RuntimeBudgetLease::active_report(&authority).ok_or_else(|| {
                Error::config(
                    stage,
                    "recall read requires an active request-scoped runtime budget lease",
                )
            })?;
        if active_report.report_id != runtime_budget.report_id {
            return Err(Error::config(
                stage,
                "recall read budget identity differs from the active request lease",
            ));
        }
        Ok(())
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
