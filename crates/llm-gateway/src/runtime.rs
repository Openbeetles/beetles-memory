use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bm_entry::{EntryRuntime, EntryRuntimeBudgetLease, EntryRuntimeManager, EntryRuntimeScope};
use bm_sdk::{ConversationKey, RuntimeBudgetReport};

use crate::{
    GatewayConfig, GatewayError, GatewayProviderConfig, GatewayUpstreamResponseBudget, Result,
};

const CONVERSATION_LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

pub struct GatewayRuntime {
    config: GatewayConfig,
    manager: EntryRuntimeManager,
    admission: Arc<GatewayRequestAdmission>,
    conversation_locks: Arc<Mutex<HashMap<String, Arc<ConversationSlot>>>>,
}

#[derive(Default)]
struct ConversationSlot {
    busy: Mutex<bool>,
    ready: Condvar,
}

pub(crate) struct GatewayConversationLockGuard {
    locks: Arc<Mutex<HashMap<String, Arc<ConversationSlot>>>>,
    map_key: String,
    slot: Option<Arc<ConversationSlot>>,
}

fn reclaim_conversation_slot(
    locks: &Mutex<HashMap<String, Arc<ConversationSlot>>>,
    map_key: &str,
    slot: Arc<ConversationSlot>,
) {
    let mut table = locks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let is_same = table
        .get(map_key)
        .is_some_and(|entry| Arc::ptr_eq(entry, &slot));
    drop(slot);
    if is_same
        && table
            .get(map_key)
            .is_some_and(|entry| Arc::strong_count(entry) == 1)
    {
        table.remove(map_key);
    }
}

impl Drop for GatewayConversationLockGuard {
    fn drop(&mut self) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        {
            let mut busy = slot
                .busy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *busy = false;
            slot.ready.notify_one();
        }
        // Reclaim the slot from the lock table once no waiters hold an Arc reference,
        // preventing unbounded HashMap memory growth across unique conversations.
        reclaim_conversation_slot(&self.locks, &self.map_key, slot);
    }
}

#[derive(Clone)]
pub struct GatewayRequestBudgetContext {
    inner: Arc<GatewayRequestBudgetContextInner>,
}

struct GatewayRequestBudgetContextInner {
    lease: EntryRuntimeBudgetLease,
    report: RuntimeBudgetReport,
    response_budget: GatewayUpstreamResponseBudget,
    _permit: GatewayRequestPermit,
}

#[derive(Default)]
struct GatewayRequestAdmission {
    active: AtomicUsize,
}

struct GatewayRequestPermit {
    admission: Arc<GatewayRequestAdmission>,
}

impl GatewayRuntime {
    pub fn open(config: GatewayConfig) -> Result<Self> {
        config.validate()?;
        let factory = bm_entry::EntryRuntimeFactory::open(config.entry.clone())
            .map_err(|error| GatewayError::runtime_unavailable(error.to_string()))?;
        Self::from_factory(config, factory)
    }

    pub fn from_factory(
        config: GatewayConfig,
        factory: bm_entry::EntryRuntimeFactory,
    ) -> Result<Self> {
        config.validate()?;
        if factory.base_config() != &config.entry {
            return Err(GatewayError::invalid_config(
                "EntryRuntimeFactory base configuration differs from GatewayConfig.entry",
            ));
        }
        let manager =
            EntryRuntimeManager::from_factory(factory, Some(config.runtime_cache.max_runtimes))
                .map_err(|error| GatewayError::runtime_unavailable(error.to_string()))?;
        Ok(Self {
            config,
            manager,
            admission: Arc::new(GatewayRequestAdmission::default()),
            conversation_locks: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub(crate) fn lock_conversation(
        &self,
        key: &ConversationKey,
    ) -> Result<GatewayConversationLockGuard> {
        self.lock_conversation_timeout(key, CONVERSATION_LOCK_WAIT_TIMEOUT)
    }

    pub(crate) fn lock_conversation_timeout(
        &self,
        key: &ConversationKey,
        timeout: Duration,
    ) -> Result<GatewayConversationLockGuard> {
        let map_key = format!(
            "{}\0{}\0{}",
            key.memory_space_id, key.channel_id, key.conversation_id
        );
        let slot = {
            let mut locks = self
                .conversation_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(
                locks
                    .entry(map_key.clone())
                    .or_insert_with(|| Arc::new(ConversationSlot::default())),
            )
        };
        let deadline = Instant::now() + timeout;
        let mut busy = slot
            .busy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *busy {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                drop(busy);
                reclaim_conversation_slot(&self.conversation_locks, &map_key, slot);
                return Err(GatewayError::conversation_turn_in_progress(
                    "another turn is currently in progress for this conversation",
                ));
            }
            let (guard, _wait_result) = slot
                .ready
                .wait_timeout(busy, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            busy = guard;
            if !*busy {
                break;
            }
        }
        *busy = true;
        drop(busy);
        Ok(GatewayConversationLockGuard {
            locks: Arc::clone(&self.conversation_locks),
            map_key,
            slot: Some(slot),
        })
    }

    pub(crate) fn config(&self) -> &GatewayConfig {
        &self.config
    }

    pub fn default_provider_name(&self) -> &str {
        &self.config.default_provider
    }

    pub fn provider_config(&self, name: &str) -> Result<GatewayProviderConfig> {
        self.config.providers.get(name).cloned().ok_or_else(|| {
            GatewayError::invalid_config(format!("gateway provider is not configured: {name}"))
        })
    }

    pub fn runtime_budget(&self) -> RuntimeBudgetReport {
        self.manager.runtime_budget()
    }

    pub fn begin_request(&self) -> Result<GatewayRequestBudgetContext> {
        let lease = self
            .manager
            .acquire_budget_lease()
            .map_err(|error| GatewayError::runtime_unavailable(error.to_string()))?;
        let report = lease.report().clone();
        let response_budget = GatewayUpstreamResponseBudget::from_report(&report);
        let permit = match self
            .admission
            .try_acquire(report.runtime_job_budget.max_concurrent_jobs)
        {
            Ok(permit) => permit,
            Err(error) => {
                self.manager
                    .execute_with_budget_lease(&lease, || Ok(()))
                    .map_err(|lease_error| {
                        GatewayError::runtime_unavailable(lease_error.to_string())
                    })?;
                return Err(error);
            }
        };
        Ok(GatewayRequestBudgetContext {
            inner: Arc::new(GatewayRequestBudgetContextInner {
                lease,
                report,
                response_budget,
                _permit: permit,
            }),
        })
    }

    pub(crate) fn execute_with_request_context<T>(
        &self,
        context: &GatewayRequestBudgetContext,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mut outcome = None;
        self.manager
            .execute_with_budget_lease(&context.inner.lease, || {
                outcome = Some(operation());
                Ok(())
            })
            .map_err(|error| GatewayError::runtime_unavailable(error.to_string()))?;
        outcome.ok_or_else(|| {
            GatewayError::runtime_unavailable("gateway budget execution produced no outcome")
        })?
    }

    pub fn max_cached_runtimes(&self) -> usize {
        self.manager.max_runtimes()
    }

    pub fn runtime_for_scope(&self, scope: EntryRuntimeScope) -> Result<Arc<EntryRuntime>> {
        self.manager
            .runtime_for_scope(scope)
            .map_err(|error| GatewayError::runtime_unavailable(error.to_string()))
    }

    pub(crate) fn runtime_for_scope_in_request(
        &self,
        context: &GatewayRequestBudgetContext,
        scope: EntryRuntimeScope,
    ) -> Result<Arc<EntryRuntime>> {
        let runtime = self.runtime_for_scope(scope)?;
        context
            .inner
            .response_budget
            .assert_report(&runtime.runtime_budget(), "runtime_scope_cache")?;
        Ok(runtime)
    }
}

impl GatewayRequestBudgetContext {
    pub fn report(&self) -> &RuntimeBudgetReport {
        &self.inner.report
    }

    pub fn report_id(&self) -> &str {
        &self.inner.report.report_id
    }

    pub fn response_budget(&self) -> &GatewayUpstreamResponseBudget {
        &self.inner.response_budget
    }
}

impl std::fmt::Debug for GatewayRequestBudgetContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewayRequestBudgetContext")
            .field("report_id", &self.report_id())
            .finish_non_exhaustive()
    }
}

impl GatewayRequestAdmission {
    fn try_acquire(self: &Arc<Self>, limit: usize) -> Result<GatewayRequestPermit> {
        let mut active = self.active.load(Ordering::Acquire);
        loop {
            if active >= limit {
                return Err(GatewayError::capacity_exceeded(format!(
                    "gateway runtime job budget exhausted at {limit} active requests"
                )));
            }
            match self.active.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(GatewayRequestPermit {
                        admission: Arc::clone(self),
                    })
                }
                Err(observed) => active = observed,
            }
        }
    }
}

impl Drop for GatewayRequestPermit {
    fn drop(&mut self) {
        self.admission.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;
    use crate::GatewayErrorKey;

    #[test]
    fn conversation_lock_times_out_with_409_and_reclaims_slot_without_leak() {
        let gateway = GatewayRuntime::open(GatewayConfig::default_for_local_dev()).expect("gw");
        let key = ConversationKey::new("space-lock", "llm.gateway", "conv-timeout").expect("key");

        let holder = gateway
            .lock_conversation_timeout(&key, Duration::from_millis(50))
            .expect("first holder acquires lock");
        let err = gateway
            .lock_conversation_timeout(&key, Duration::from_millis(30))
            .err()
            .expect("second waiter must time out");
        assert_eq!(err.key(), GatewayErrorKey::ConversationTurnInProgress);

        drop(holder);
        let remaining = gateway
            .conversation_locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len();
        assert_eq!(
            remaining, 0,
            "conversation_locks table must reclaim slot after timeout and holder drop"
        );
    }
}
