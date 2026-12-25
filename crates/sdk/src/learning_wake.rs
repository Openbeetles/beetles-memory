use std::sync::{Arc, Mutex, Weak};

use crate::{MemoryLearningAttachmentIdentity, MemoryLearningWakeSink};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LearningWakeScopeMode {
    ExactScope,
    SubjectWide,
}

struct LearningWakeSubscriber {
    identity: MemoryLearningAttachmentIdentity,
    mode: LearningWakeScopeMode,
    sink: Weak<dyn MemoryLearningWakeSink>,
}

#[derive(Default)]
pub(crate) struct LearningWakeRegistry {
    subscribers: Mutex<Vec<LearningWakeSubscriber>>,
}

impl LearningWakeRegistry {
    pub(crate) fn register(
        &self,
        identity: MemoryLearningAttachmentIdentity,
        mode: LearningWakeScopeMode,
        sink: Arc<dyn MemoryLearningWakeSink>,
    ) {
        let weak = Arc::downgrade(&sink);
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        subscribers.retain(|registered| registered.sink.strong_count() > 0);
        if subscribers.iter().any(|existing| {
            existing.identity == identity && existing.mode == mode && existing.sink.ptr_eq(&weak)
        }) {
            return;
        }
        subscribers.push(LearningWakeSubscriber {
            identity,
            mode,
            sink: weak,
        });
    }

    pub(crate) fn notify(
        &self,
        producer: impl FnOnce() -> crate::Result<MemoryLearningAttachmentIdentity>,
    ) {
        let live = {
            let mut subscribers = self
                .subscribers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            subscribers.retain(|registered| registered.sink.strong_count() > 0);
            if subscribers.is_empty() {
                return;
            }
            let Ok(producer) = producer() else {
                return;
            };
            subscribers
                .iter()
                .filter(|registered| match registered.mode {
                    LearningWakeScopeMode::ExactScope => registered.identity == producer,
                    LearningWakeScopeMode::SubjectWide => {
                        registered.identity.shares_subject_with(&producer)
                    }
                })
                .filter_map(|registered| registered.sink.upgrade())
                .collect::<Vec<_>>()
        };
        for sink in live {
            sink.wake();
        }
    }
}
