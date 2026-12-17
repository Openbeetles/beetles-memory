use super::*;
use bm_core::task_execution::{TaskArtifactRecord, TaskRunRecord};

impl MemoryRuntime {
    pub fn record_task_run(&self, record: TaskRunRecord) -> Result<()> {
        const OP: &str = "write.task_run";
        self.ensure_visible(OP, self.capabilities.write)?;
        let platform = self.store_platform_for_memory_space(OP)?;
        platform.task_run_upsert_for_subject(&self.config.subject_id, &record)?;
        self.audit(OP, true, "task_run_recorded");
        Ok(())
    }

    pub fn record_task_artifact(&self, record: TaskArtifactRecord) -> Result<()> {
        const OP: &str = "write.task_artifact";
        self.ensure_visible(OP, self.capabilities.write)?;
        let platform = self.store_platform_for_memory_space(OP)?;
        platform.task_artifact_put_for_subject(&self.config.subject_id, &record)?;
        self.audit(OP, true, "task_artifact_recorded");
        Ok(())
    }

    pub fn list_active_task_runs_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
        const OP: &str = "query.task_run";
        self.ensure_visible(OP, self.capabilities.recall)?;
        let platform = self.store_platform_for_memory_space(OP)?;
        platform.task_run_list_active_for_chat_subject(
            &self.config.subject_id,
            channel,
            chat_id,
            limit,
        )
    }

    pub fn list_task_artifacts_for_run(
        &self,
        run_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskArtifactRecord>> {
        const OP: &str = "query.task_artifact";
        self.ensure_visible(OP, self.capabilities.recall)?;
        let platform = self.store_platform_for_memory_space(OP)?;
        platform.task_artifact_list_for_run_subject(&self.config.subject_id, run_id, limit)
    }
}
