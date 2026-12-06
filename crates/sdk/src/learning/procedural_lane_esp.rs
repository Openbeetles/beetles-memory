use super::*;

impl MemoryLearningEngine {
    pub(super) fn probe_procedural_lane(runtime: &MemoryRuntime) -> Result<()> {
        let _ = runtime;
        Ok(())
    }

    pub(super) fn discover_procedural_lane(
        &self,
        _now_secs: u64,
    ) -> Result<LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
        Ok(LearningQueueDiscovery::default())
    }

    pub(super) fn run_procedural_cycle(
        &self,
        _job: Box<ProceduralFeedbackJobV2>,
        _request: &MemoryLearningCycleRequest,
        _now_secs: u64,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        unreachable!("compact profile never discovers procedural work")
    }
}
