use std::sync::{Arc, Mutex, OnceLock};

use bm_sdk::{MemoryLearningServiceControlAuthorities, MemoryRuntime, Result};

use super::{lock_recover, EntryRuntime};
use crate::learning_service::LearningRegistration;
use crate::{MemoryLearningService, MemoryLearningUnavailable};

pub(super) struct LearningSlot {
    at_open: LearningRegistration,
    retry: Option<Box<CapacityRetry>>,
}

struct CapacityRetry {
    controls: Arc<MemoryLearningServiceControlAuthorities>,
    admission: Mutex<()>,
    resolved: OnceLock<LearningRegistration>,
}

impl LearningSlot {
    pub(super) fn settled(at_open: LearningRegistration) -> Self {
        Self {
            at_open,
            retry: None,
        }
    }

    pub(super) fn join(
        service: &MemoryLearningService,
        runtime: Arc<MemoryRuntime>,
        controls: MemoryLearningServiceControlAuthorities,
    ) -> Result<Self> {
        let controls = Arc::new(controls);
        let at_open = service.register_runtime(runtime, Arc::clone(&controls))?;
        let retry = matches!(at_open, Err(MemoryLearningUnavailable::AtCapacity)).then(|| {
            Box::new(CapacityRetry {
                controls,
                admission: Mutex::new(()),
                resolved: OnceLock::new(),
            })
        });
        Ok(Self { at_open, retry })
    }

    pub(super) fn current(&self) -> &LearningRegistration {
        self.retry
            .as_ref()
            .and_then(|retry| retry.resolved.get())
            .unwrap_or(&self.at_open)
    }
}

impl EntryRuntime {
    /// The admission snapshot stays stable after a successful cache-hit retry.
    pub fn memory_learning_unavailable_at_open(&self) -> Option<MemoryLearningUnavailable> {
        self.learning_attachment.at_open.as_ref().err().copied()
    }

    pub(super) fn retry_learning_registration(&self) -> Result<()> {
        let Some(retry) = &self.learning_attachment.retry else {
            return Ok(());
        };
        if retry.resolved.get().is_some() {
            return Ok(());
        }
        // The manager and eviction locks have been released. Serialize only
        // this instance's attempts, leaving status reads and other scopes free.
        let _guard = lock_recover(&retry.admission);
        if retry.resolved.get().is_none() {
            let result = self
                .learning_service()?
                .register_runtime(Arc::clone(&self.runtime), Arc::clone(&retry.controls))?;
            if !matches!(result, Err(MemoryLearningUnavailable::AtCapacity)) {
                retry.resolved.get_or_init(|| result);
            }
        }
        Ok(())
    }
}
