//! Host store authority. A runtime can consume its mount but cannot issue grants.
use super::{Error, MemoryRuntime, Result, StorePlatform, SubjectRegistry};
use crate::SubjectAuthorityRoot;
use bm_core::memory::{
    LongTermMemorySourceScope, LongTermMemoryVersionMaterial, MemorySubjectVisibilityDecision,
    MemorySubjectVisibilityPolicy,
};
use std::sync::Arc;

#[path = "soul_disclosure.rs"]
mod soul_disclosure;
pub(super) use soul_disclosure::AuthorizedModel;

const STAGE: &str = "subject_authority";

impl StorePlatform {
    pub(crate) fn subject_authority_root(
        &self,
        space: &str,
    ) -> Result<Option<SubjectAuthorityRoot>> {
        self.read_subject_authority(space)
    }

    pub(crate) fn initialize_subject_registry(
        &self,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        if let Some(current) = self.read_subject_authority(&registry.memory_space_id)? {
            return if current.registry == registry {
                Ok(current)
            } else {
                Err(Error::conflict(STAGE, "registry_expectation_mismatch"))
            };
        }
        let root = Self::initial_subject_root(registry)?;
        self.compare_exchange_subject_authority(None, &root)?;
        Ok(root)
    }

    fn initial_subject_root(registry: SubjectRegistry) -> Result<SubjectAuthorityRoot> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|_| Error::config_code(STAGE, "random_unavailable"))?;
        SubjectAuthorityRoot::new(registry, u64::from_le_bytes(bytes))
            .map_err(|_| Error::config_code(STAGE, "invalid_initial_registry"))
    }

    pub(crate) fn compare_exchange_subject_registry(
        &self,
        expected: &SubjectAuthorityRoot,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        if expected.registry == registry {
            return self
                .read_subject_authority(&registry.memory_space_id)?
                .filter(|current| current == expected)
                .ok_or_else(|| Error::conflict(STAGE, "stale_subject_authority"));
        }
        let next = expected
            .next(registry)
            .map_err(|_| Error::config_code(STAGE, "invalid_registry_transition"))?;
        self.compare_exchange_subject_authority(Some(expected), &next)?;
        Ok(next)
    }

    pub(super) fn bind_authority(
        self,
        observed: Option<SubjectAuthorityRoot>,
        registry: &SubjectRegistry,
    ) -> Result<(Self, bm_core::memory::authorization::ReadStamp)> {
        let root = match observed {
            Some(root) => root,
            None if self.has_subject_authority_directory()? => {
                let root = self
                    .read_subject_authority(&registry.memory_space_id)?
                    .ok_or_else(|| {
                        Error::config_code(STAGE, "explicit_space_initialization_required")
                    })?;
                if &root.registry != registry {
                    return Err(Error::conflict(STAGE, "registry_expectation_mismatch"));
                }
                root
            }
            None => {
                // A parallel first mount may have completed the same initialization.
                let initial = Self::initial_subject_root(registry.clone())?;
                match self.bootstrap_subject_authority(&initial) {
                    Ok(()) => initial,
                    Err(error) => match self.read_subject_authority(&registry.memory_space_id)? {
                        Some(root) if &root.registry == registry => root,
                        _ => return Err(error),
                    },
                }
            }
        };
        let stamp = root.read_stamp();
        Ok((self.with_subject_authority(Arc::new(root)), stamp))
    }
}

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
        self.config
            .store_platform
            .as_ref()
            .ok_or_else(|| Error::config_code(STAGE, "store_unavailable"))?
            .check_mounted_authority()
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
