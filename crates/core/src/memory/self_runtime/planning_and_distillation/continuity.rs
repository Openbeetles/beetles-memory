use super::{SelfRuntimePlannedEffectV1, SelfRuntimePlanningJournal};
use crate::error::{Error, Result};
use crate::memory::{
    plan_continuity_capsules, ContinuityCapsule, ContinuityCapsuleDraft, ContinuityCapsuleStore,
    ContinuityCapsuleWriteOutcome, MAX_CONTINUITY_CAPSULES,
};

pub(super) struct PlanningContinuityCapsuleStore<'a> {
    pub(super) base: &'a dyn ContinuityCapsuleStore,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl PlanningContinuityCapsuleStore<'_> {
    // 先完成外部持久化读取。只在批内重放与记入新变更期间持有日志锁。
    fn with_view<T>(
        &self,
        action: impl FnOnce(Vec<ContinuityCapsule>, &mut Vec<SelfRuntimePlannedEffectV1>) -> Result<T>,
    ) -> Result<T> {
        let mut entries = self.base.list(MAX_CONTINUITY_CAPSULES + 1)?;
        if entries.len() > MAX_CONTINUITY_CAPSULES {
            return Err(Error::config_code(
                "continuity_capsule_plan",
                "capsule_set_over_capacity",
            ));
        }
        let mut effects = self.journal.effects();
        for effect in effects.iter() {
            if let SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes } = effect {
                changes.apply_to(&mut entries)?;
            }
        }
        action(entries, &mut effects)
    }

    fn materialize(&self) -> Result<Vec<ContinuityCapsule>> {
        self.with_view(|entries, _| Ok(entries))
    }
}

impl ContinuityCapsuleStore for PlanningContinuityCapsuleStore<'_> {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        self.with_view(|entries, effects| {
            let (changes, outcome) = plan_continuity_capsules(&entries, drafts, now_secs)?;
            effects.push(SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes });
            Ok(outcome)
        })
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        Ok(self
            .materialize()?
            .into_iter()
            .find(|c| c.capsule_id == capsule_id))
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        let mut entries = self.materialize()?;
        entries.truncate(limit);
        Ok(entries)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.materialize()?.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::self_runtime::tests::StubContinuityCapsuleStore;

    #[test]
    fn continuity_capsule_journal_keeps_same_second_effects_and_replays_in_order() {
        let base = StubContinuityCapsuleStore::default();
        let journal = SelfRuntimePlanningJournal::new(Vec::new());
        let store = PlanningContinuityCapsuleStore {
            base: &base,
            journal: &journal,
        };
        let draft = |id: &str| ContinuityCapsuleDraft {
            scope_id: "chat".to_owned(),
            run_id: id.to_owned(),
            topic: "同一主题".to_owned(),
            summary: id.to_owned(),
            ..Default::default()
        };
        assert_eq!(store.upsert_many(&[draft("a")], 100).unwrap().total, 1);
        assert_eq!(store.upsert_many(&[draft("b")], 100).unwrap().total, 2);
        let view = store.list(10).unwrap();
        assert_eq!(view.len(), 2);
        assert_eq!(base.count().unwrap(), 0);
        let effects = journal.into_effects();
        assert_eq!(effects.len(), 2);
        let seeded = SelfRuntimePlanningJournal::new(effects);
        let staged = PlanningContinuityCapsuleStore {
            base: &base,
            journal: &seeded,
        };
        assert_eq!(staged.list(10).unwrap(), view);
        let prior = view.iter().find(|c| c.run_id == "a").unwrap();
        let mut updated = draft("a");
        updated.topic = "下一阶段".to_owned();
        assert_eq!(staged.upsert_many(&[updated], 100).unwrap().total, 2);
        assert_eq!(
            staged.get(&prior.capsule_id).unwrap().unwrap().topic,
            "下一阶段"
        );

        base.upsert_many(&[draft("并发")], 101).unwrap();
        assert!(matches!(
            staged.upsert_many(&[draft("c")], 102),
            Err(Error::Conflict { .. })
        ));
        assert_eq!(seeded.effects().len(), 3);
        assert_eq!(base.count().unwrap(), 1);
    }
}
