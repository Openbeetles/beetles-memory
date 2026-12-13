//! The worker owns maintenance. A host may borrow its place once, never its
//! provider, authority or private context. No external code runs under the gate.
use super::*;

impl MemoryLearningServiceBuilder {
    /// Give the starting subject a bounded scan before automatic maintenance.
    /// Requires subject-wide discovery and idle ticks. Other subjects are unchanged.
    pub fn idle_review_window(mut self, duration: Duration) -> Self {
        self.review_window = Some(duration);
        self
    }
}

type Cadence = (Option<u64>, u64);

struct Window {
    registration: Weak<AtomicBool>,
    deadline: Instant,
    cadence: Cadence,
}

enum Phase {
    Ready,
    Open(Arc<Window>),
    Checking(Arc<Window>),
    Running(Arc<Window>),
    Maintenance,
    Rest(Instant),
}

pub(super) struct Gate {
    duration: Duration,
    phase: Mutex<Phase>,
}

impl Gate {
    pub(super) fn new(duration: Duration, wide: bool, enabled: bool) -> bm_sdk::Result<Self> {
        if !wide || !enabled || duration.is_zero() || duration > Duration::from_secs(60) {
            return Err(bm_sdk::Error::invalid_input(
                "idle_review_window",
                "requires subject-wide idle ticks and a window in (0, 60s]",
            ));
        }
        Ok(Self {
            duration,
            phase: Mutex::new(Phase::Ready),
        })
    }

    // Discovery may enter a long provider call. Suspend admission before it
    // starts, but preserve the original window through an empty notification.
    pub(super) fn begin_discovery(&self) {
        let mut phase = lock_recover(&self.phase);
        if let Phase::Open(w) = &*phase {
            *phase = Phase::Checking(w.clone());
        }
    }

    pub(super) fn cancel_scan(&self) {
        let mut phase = lock_recover(&self.phase);
        if matches!(*phase, Phase::Checking(_)) {
            *phase = Phase::Maintenance;
        }
    }

    // Only called by the single learning worker after no_due_learning_job.
    fn wait(
        &self,
        registration: &Arc<AtomicBool>,
        cadence: Option<Cadence>,
        now: Instant,
    ) -> Option<MemoryLearningWake> {
        let mut phase = lock_recover(&self.phase);
        let until = match (&*phase, cadence) {
            (Phase::Running(_), _) => return Some(MemoryLearningWake::OnNotification),
            (Phase::Rest(until), _) if *until > now => *until,
            (Phase::Open(w) | Phase::Checking(w), Some(current))
                if w.deadline > now
                    && w.cadence == current
                    && w.registration.ptr_eq(&Arc::downgrade(registration)) =>
            {
                let deadline = w.deadline;
                *phase = Phase::Open(w.clone());
                deadline
            }
            (Phase::Ready | Phase::Rest(_), Some(current)) => {
                let deadline = now + self.duration;
                *phase = Phase::Open(Arc::new(Window {
                    registration: Arc::downgrade(registration),
                    deadline,
                    cadence: current,
                }));
                deadline
            }
            _ => {
                *phase = Phase::Maintenance;
                return None;
            }
        };
        Some(MemoryLearningWake::After(
            until.saturating_duration_since(now),
        ))
    }
}

impl ServiceInner {
    pub(super) fn review_for(&self, attachment: &AttachedRuntime) -> Option<&Gate> {
        self.review
            .as_ref()
            .filter(|_| self.authority.shares_subject_with(&attachment.identity))
    }

    fn resume_maintenance(&self) {
        // The original registration may have been replaced during a slow call.
        for reg in lock_recover(&self.attachments).iter() {
            if self.review_for(reg).is_some() {
                reg.schedule.wake();
            }
        }
    }
}

fn eligible(reg: &AttachedRuntime) -> bm_sdk::Result<Option<Cadence>> {
    let rt = reg.engine.runtime();
    let read = rt.read_autonomy_cadence()?;
    if read.availability != bm_sdk::AutonomyCadenceAvailability::Ready
        || !read.idle_enabled
        || read
            .next_eligible_idle_at
            .is_some_and(|t| t > rt.config().clock.now_secs())
    {
        return Ok(None);
    }
    Ok(read
        .idle_interval_secs
        .map(|interval| (read.last_autonomy_run_at, interval)))
}

pub(super) fn coordinate(
    inner: &ServiceInner,
    reg: &AttachedRuntime,
) -> bm_sdk::Result<Option<(Option<MemoryLearningWake>, String)>> {
    let Some(gate) = inner.review_for(reg) else {
        return run_idle_autonomy_tick_if_due(inner, reg);
    };
    let cadence = eligible(reg).ok().flatten();
    if let Some(wake) = gate.wait(&reg.active, cadence, Instant::now()) {
        return Ok(Some((Some(wake), "idle_review_deferred".into())));
    }
    let result = run_idle_autonomy_tick_if_due(inner, reg);
    // An empty tick doesn't advance business time. Prevent wake storms from
    // manufacturing scan windows, without delaying learning notifications.
    let fallback = Duration::from_millis(inner.limits.reconciliation_interval_ms);
    let next = match &result {
        Ok(Some((Some(MemoryLearningWake::After(delay)), _))) => (*delay).min(fallback),
        _ => fallback,
    };
    let phase = if cadence.is_some() && eligible(reg).ok().flatten() == cadence {
        Phase::Rest(Instant::now() + next)
    } else {
        Phase::Ready
    };
    *lock_recover(&gate.phase) = phase;
    result
}

/// Non-serializable identity of one scheduling window. Never an action grant.
pub struct IdleReviewOffer {
    service: Weak<ServiceInner>,
    window: Arc<Window>,
}

impl IdleReviewOffer {
    /// Scan time remaining. A running review stays exclusive beyond zero.
    pub fn remaining(&self) -> Duration {
        self.window
            .deadline
            .saturating_duration_since(Instant::now())
    }

    /// Check local scheduling ownership. Recheck actual authority separately.
    pub fn is_active(&self) -> bool {
        let Some(inner) = self.service.upgrade() else {
            return false;
        };
        let Some(gate) = &inner.review else {
            return false;
        };
        let phase = lock_recover(&gate.phase);
        if inner.stop.load(Ordering::Acquire)
            || inner.done.load(Ordering::Acquire)
            || !self
                .window
                .registration
                .upgrade()
                .is_some_and(|a| a.load(Ordering::Acquire))
        {
            return false;
        }
        match &*phase {
            Phase::Open(w) | Phase::Checking(w) => {
                Arc::ptr_eq(w, &self.window) && !self.remaining().is_zero()
            }
            Phase::Running(w) => Arc::ptr_eq(w, &self.window),
            _ => false,
        }
    }
}

struct Running<'a>(&'a ServiceInner, &'a Gate);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *lock_recover(&self.1.phase) = Phase::Maintenance;
        self.0.resume_maintenance();
    }
}

impl MemoryLearningAttachment {
    fn review_registration(&self) -> bm_sdk::Result<(Arc<ServiceInner>, Arc<AttachedRuntime>)> {
        let stopped = || bm_sdk::Error::conflict("idle_review", "inactive attachment");
        let inner = self.inner.upgrade().ok_or_else(stopped)?;
        let reg = self.registration.upgrade().ok_or_else(stopped)?;
        if inner.stop.load(Ordering::Acquire)
            || inner.done.load(Ordering::Acquire)
            || self.detached.load(Ordering::Acquire)
            || !reg.active.load(Ordering::Acquire)
        {
            return Err(stopped());
        }
        Ok((inner, reg))
    }

    /// Read the current window without reserving, renewing or consuming it.
    pub fn idle_review_offer(&self) -> bm_sdk::Result<Option<IdleReviewOffer>> {
        let (inner, reg) = self.review_registration()?;
        let Some(gate) = inner.review_for(&reg) else {
            return Ok(None);
        };
        let phase = lock_recover(&gate.phase);
        Ok(match &*phase {
            Phase::Open(w)
                if w.deadline > Instant::now()
                    && w.registration.ptr_eq(&Arc::downgrade(&reg.active)) =>
            {
                Some(IdleReviewOffer {
                    service: self.inner.clone(),
                    window: w.clone(),
                })
            }
            _ => None,
        })
    }

    /// Run one synchronous review in place. The caller must bind the original
    /// subject and verify a due SDK opportunity inside the closure. None means
    /// the closure did not start (including while learning is being checked). Do not
    /// enqueue work and return early. Cancellation must drain the real call.
    pub fn try_with_idle_review<T>(
        &self,
        offer: &IdleReviewOffer,
        run: impl FnOnce() -> bm_sdk::Result<T>,
    ) -> bm_sdk::Result<Option<T>> {
        let (inner, reg) = self.review_registration()?;
        let Some(gate) = inner.review_for(&reg) else {
            return Ok(None);
        };
        if !offer
            .window
            .registration
            .ptr_eq(&Arc::downgrade(&reg.active))
            || !offer.is_active()
        {
            return Ok(None);
        }
        let current = eligible(&reg);
        {
            let mut phase = lock_recover(&gate.phase);
            if !matches!(&*phase, Phase::Open(w) if Arc::ptr_eq(w, &offer.window)) {
                return Ok(None);
            }
            if inner.stop.load(Ordering::Acquire)
                || inner.done.load(Ordering::Acquire)
                || self.detached.load(Ordering::Acquire)
                || !reg.active.load(Ordering::Acquire)
            {
                return Err(bm_sdk::Error::conflict(
                    "idle_review",
                    "inactive attachment",
                ));
            }
            if offer.remaining().is_zero()
                || current.as_ref().ok().copied().flatten() != Some(offer.window.cadence)
            {
                *phase = Phase::Maintenance;
                drop(phase);
                inner.resume_maintenance();
                return current.map(|_| None);
            }
            *phase = Phase::Running(offer.window.clone());
        }
        let _guard = Running(&inner, gate);
        run().map(Some)
    }

    /// Return an unclaimed scan early. A stale offer cannot affect another round.
    pub fn yield_to_maintenance(&self, offer: &IdleReviewOffer) -> bm_sdk::Result<bool> {
        let (inner, reg) = self.review_registration()?;
        let Some(gate) = inner.review_for(&reg) else {
            return Ok(false);
        };
        let mut phase = lock_recover(&gate.phase);
        if !matches!(&*phase, Phase::Open(w) | Phase::Checking(w) if Arc::ptr_eq(w, &offer.window)
            && w.registration.ptr_eq(&Arc::downgrade(&reg.active)) && w.deadline > Instant::now())
        {
            return Ok(false);
        }
        *phase = Phase::Maintenance;
        drop(phase);
        inner.resume_maintenance();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_deadline_and_notifications_do_not_extend_or_reopen_a_scan() {
        let span = Duration::from_secs(10);
        let gate = Gate::new(span, true, true).unwrap();
        let reg = Arc::new(AtomicBool::new(true));
        let cadence = Some((None, 900));
        let now = Instant::now();
        assert_eq!(
            gate.wait(&reg, cadence, now),
            Some(MemoryLearningWake::After(span))
        );
        for i in 1..10 {
            let passed = Duration::from_secs(i);
            gate.begin_discovery();
            assert_eq!(
                gate.wait(&reg, cadence, now + passed),
                Some(MemoryLearningWake::After(span - passed))
            );
        }
        assert_eq!(gate.wait(&reg, cadence, now + span), None);
        assert!(matches!(*lock_recover(&gate.phase), Phase::Maintenance));
        let next = now + span + span;
        *lock_recover(&gate.phase) = Phase::Rest(next);
        assert_eq!(
            gate.wait(&reg, cadence, next - Duration::from_secs(1)),
            Some(MemoryLearningWake::After(Duration::from_secs(1)))
        );
        assert_eq!(
            gate.wait(&reg, cadence, next),
            Some(MemoryLearningWake::After(span))
        );
    }
}
