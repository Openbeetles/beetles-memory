use bm_core::memory::{
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceExecutionBlockReasonV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJobRefV2, PostTurnGovernanceJobStatusV2,
};
use bm_core::{Error, Result};
use serde::Deserialize;

use super::governance_maint::NS_GOV_JOB;
use super::MemoryRuntime;
use crate::learning::SemanticLearningDiscovery;
use crate::semantic_discovery::{configuration_block, ConfigurationProbe, SemanticJobSchedule};

/// Compact stores keep jobs as individual records. The streaming decoder
/// skips disclosure material, candidate payloads and receipts until selection.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactJobSchedule {
    schema_version: u32,
    job_id: String,
    scope_index_key: String,
    identity: PostTurnGovernanceIdentityV2,
    status: PostTurnGovernanceJobStatusV2,
    execution_binding: PostTurnGovernanceExecutionBindingV1,
    execution_block_authority: Option<BlockReason>,
    state_revision: u64,
    next_attempt_at: Option<u64>,
    lease_until: Option<u64>,
    created_at: u64,
    updated_at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlockReason {
    typed_block_reason: PostTurnGovernanceExecutionBlockReasonV1,
}

impl MemoryRuntime {
    pub(crate) fn discover_semantic_governance_job(
        &self,
        subject_wide: bool,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<SemanticLearningDiscovery> {
        self.shared_runtime_budget();
        let mut schedule = SemanticJobSchedule::default();
        let mut after = None;
        let prefix = self.governance_job_prefix();
        loop {
            // A job may consume the entire admitted output budget. Finish its
            // bounded read before looking up any immutable binding.
            let Some((key, bytes)) = self
                .config
                .store
                .list_after(NS_GOV_JOB, &prefix, after.as_deref(), 1)?
                .pop()
            else {
                break;
            };
            let row: CompactJobSchedule = bm_core::compact_runtime::json::from_slice(&bytes)
                .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))?;
            drop(bytes);
            after = Some(key.clone());
            if row.identity.memory_space_id != self.config.memory_space_id
                || row.identity.mounted_subject_id != self.config.subject_id
                || (!subject_wide
                    && (row.identity.channel_id != self.config.scope.channel
                        || row.identity.chat_id != self.config.scope.chat_id))
            {
                continue;
            }
            schedule.observe(
                &row.scope_index_key,
                PostTurnGovernanceJobRefV2 {
                    job_schema_version: row.schema_version,
                    job_key: row.job_id.clone(),
                    job_id: row.job_id,
                    state_revision: row.state_revision,
                    status: row.status,
                    next_attempt_at: row.next_attempt_at,
                    lease_until: row.lease_until,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                },
                now_secs,
                execution_available,
                |_| {
                    Ok(ConfigurationProbe {
                        loaded: None,
                        reason: configuration_block(
                            row.execution_block_authority
                                .map(|auth| auth.typed_block_reason),
                            || {
                                Ok(self
                                    .find_governance_binding_snapshot(&row.execution_binding)?
                                    .is_some())
                            },
                        )?,
                    })
                },
            )?;
        }
        schedule.resolve(|id| self.governance_job_status_boxed(id))
    }
}
