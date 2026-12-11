use super::*;

impl StorePlatform {
    /// All reads made through the supplied platform see this writer's transaction.
    pub(crate) fn with_atomic_write<T>(
        &self,
        stage: &'static str,
        plan: impl FnOnce(StorePlatform) -> Result<T>,
    ) -> Result<T> {
        let _guard = self.lock_transaction(stage)?;
        let admission = self.current_store_transaction_admission()?;
        let mut plan = Some(plan);
        let mut result = None;
        self.engine.with_atomic_write(&mut |engine| {
            let plan = plan
                .take()
                .expect("store engine invokes write planner once");
            let scoped = Self {
                engine,
                transaction_mutex: Arc::new(Mutex::new(())),
                learning_wake_registry: Arc::default(),
                ..self.clone()
            };
            result = Some(plan(scoped)?);
            admission.validate_inside_engine_fence(self.capacity, self.engine.admission_authority())
        })?;
        result.ok_or_else(|| Error::config(stage, "store engine skipped write planner"))
    }
}
