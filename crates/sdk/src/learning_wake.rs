use std::sync::{Arc, Mutex, Weak};

use crate::{MemoryLearningAttachmentIdentity, MemoryLearningWakeSink};

#[derive(Default)]
pub(crate) struct LearningWakeRegistry {
    subscribers: Mutex<
        Vec<(
            MemoryLearningAttachmentIdentity,
            Weak<dyn MemoryLearningWakeSink>,
        )>,
    >,
}

impl LearningWakeRegistry {
    pub(crate) fn register(
        &self,
        identity: MemoryLearningAttachmentIdentity,
        sink: Arc<dyn MemoryLearningWakeSink>,
    ) {
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        subscribers.retain(|(_, sink)| sink.strong_count() > 0);
        subscribers.push((identity, Arc::downgrade(&sink)));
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
            subscribers.retain(|(_, sink)| sink.strong_count() > 0);
            if subscribers.is_empty() {
                return;
            }
            let Ok(producer) = producer() else {
                return;
            };
            subscribers
                .iter()
                .filter(|(subscriber, _)| subscriber.shares_subject_with(&producer))
                .filter_map(|(_, sink)| sink.upgrade())
                .collect::<Vec<_>>()
        };
        for sink in live {
            sink.wake();
        }
    }
}
