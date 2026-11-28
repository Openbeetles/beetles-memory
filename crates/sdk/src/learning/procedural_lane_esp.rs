use super::*;

impl MemoryLearningEngine {
    pub(super) fn probe_procedural_lane(runtime: &MemoryRuntime) -> Result<()> {
        let _ = runtime;
        Ok(())
    }

    pub(super) fn try_run_procedural_lane(
        &self,
        _request: &MemoryLearningCycleRequest,
        _now_secs: u64,
        _has_semantic_job: bool,
        _prefer_procedural: bool,
    ) -> Result<Option<MemoryLearningCycleOutcome>> {
        Ok(None)
    }
}
