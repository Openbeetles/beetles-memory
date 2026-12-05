use super::*;

impl StorePlatform {
    pub(crate) fn with_atomic_turn_batch<T>(
        &self,
        plan: impl FnOnce(StorePlatform) -> Result<T>,
    ) -> Result<T> {
        let _guard = self.lock_transaction("finalize_turn_batch")?;
        let admission = self.current_store_transaction_admission()?;
        let mut plan = Some(plan);
        let mut result = None;
        self.engine.with_atomic_turn_batch(&mut |engine| {
            let plan = plan.take().expect("batch engine invokes planner once");
            let scoped = Self {
                engine,
                transaction_mutex: Arc::new(Mutex::new(())),
                ..self.clone()
            };
            result = Some(plan(scoped)?);
            admission.validate_inside_engine_fence(self.capacity, self.engine.admission_authority())
        })?;
        result.ok_or_else(|| Error::config("finalize_turn_batch", "batch engine skipped planner"))
    }
}
