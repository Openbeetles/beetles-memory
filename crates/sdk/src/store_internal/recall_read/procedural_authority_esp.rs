#![allow(dead_code)]
use super::*;

#[derive(Clone, Debug)]
pub(crate) struct MaterializedAgentToolExperienceScopeClosure {
    owners: Vec<bm_core::skills::AgentToolExperienceReadProjectionV1>,
}

impl MaterializedAgentToolExperienceScopeClosure {
    pub(crate) fn read_availability(&self) -> ProceduralLearningReadAvailabilityV1 {
        ProceduralLearningReadAvailabilityV1::Ready
    }

    pub(crate) fn owners(&self) -> &[bm_core::skills::AgentToolExperienceReadProjectionV1] {
        &self.owners
    }
}

impl RecallImmutableReadContext<'_> {
    pub(super) fn materialize_subject_learning_fence(
        &mut self,
        _memory_space_id: &str,
        _subject_id: &str,
    ) -> Result<Option<ProceduralLearningReadAvailabilityV1>> {
        Ok(Some(ProceduralLearningReadAvailabilityV1::Ready))
    }

    pub(crate) fn materialize_agent_tool_experience_scope(
        &mut self,
        _memory_space_id: &str,
        _owning_scope: &AgentToolExperienceOwningScopeV1,
        _max_owners_per_scope: usize,
        _max_revisions_per_owner: usize,
        _as_of_time: Option<u64>,
    ) -> Result<()> {
        Ok(())
    }

    pub(super) fn filter_feedback_derived_runtime_skills(
        &mut self,
        _memory_space_id: &str,
        _mounted_subject_id: &str,
        records: Vec<RuntimeSkillOwnerRecord>,
    ) -> Result<Vec<RuntimeSkillOwnerRecord>> {
        if records.iter().any(super::depends_on_feedback) {
            return Err(Error::config_code(
                "procedural_read_authority",
                "unsupported_plane_on_esp",
            ));
        }
        Ok(records)
    }
}
