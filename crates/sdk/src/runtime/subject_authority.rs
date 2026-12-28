//! Host store authority. A runtime can consume its mount but cannot issue grants.
use super::{MemoryRuntime, Result};
use bm_core::memory::{
    LongTermMemorySourceScope, LongTermMemoryVersionMaterial, MemorySubjectVisibilityDecision,
    MemorySubjectVisibilityPolicy,
};

#[path = "soul_disclosure.rs"]
mod soul_disclosure;
pub(super) use soul_disclosure::AuthorizedModel;

impl MemoryRuntime {
    pub(crate) fn share_mount(&self) -> crate::Result<(&str, crate::ProfileId, u64)> {
        self.ensure_subject_authority()?;
        Ok((
            &self.config.subject_authority_stamp.authority_digest,
            self.config.profile,
            self.config.clock.now_secs(),
        ))
    }

    pub(crate) fn ensure_subject_authority(&self) -> Result<()> {
        self.config.store_platform.check_mounted_authority()
    }
}

impl MemoryRuntime {
    pub(super) fn fact_visibility(
        &self,
        policy: &MemorySubjectVisibilityPolicy,
        scope: LongTermMemorySourceScope,
        source_chat: Option<&str>,
    ) -> Result<MemorySubjectVisibilityDecision> {
        if !scope.permits_chat(source_chat, &self.config.scope.chat_id) {
            return Ok(MemorySubjectVisibilityDecision::Denied);
        }
        self.subject_visibility_decision_for_subject(
            policy,
            &self.config.scoped_runtime.mounted_subject_id,
        )
    }
    pub(super) fn material_visibility(
        &self,
        material: &LongTermMemoryVersionMaterial,
    ) -> Result<MemorySubjectVisibilityDecision> {
        let content = &material.governed_content;
        self.fact_visibility(
            &material.subject_visibility,
            content.source_scope,
            content.source_chat_id.as_deref(),
        )
    }
}
