use super::planning::continuity_capsule_from_draft;
use super::*;

#[derive(Clone)]
struct StubStore {
    entries: Vec<ContinuityCapsule>,
}

impl ContinuityCapsuleStore for StubStore {
    fn upsert_many(
        &self,
        _drafts: &[ContinuityCapsuleDraft],
        _now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        Ok(ContinuityCapsuleWriteOutcome::default())
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        Ok(self
            .entries
            .iter()
            .find(|entry| entry.capsule_id == capsule_id)
            .cloned())
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        Ok(self.entries.iter().take(limit).cloned().collect())
    }

    fn count(&self) -> Result<usize> {
        Ok(self.entries.len())
    }
}

#[test]
fn stable_id_prefers_run_identity_over_kind_shift() {
    let active = ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::WorkSession,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-1".to_string(),
        run_id: "run-1".to_string(),
        topic: "memory enhancement".to_string(),
        summary: "continue retrieval work".to_string(),
        ..Default::default()
    };
    let done = ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::TaskResolution,
        outcome: "phase closed".to_string(),
        status: ContinuityCapsuleStatus::Done,
        ..active.clone()
    };
    assert_eq!(
        continuity_capsule_from_draft(&active, 1)
            .unwrap()
            .capsule_id,
        continuity_capsule_from_draft(&done, 1).unwrap().capsule_id
    );
}

#[test]
fn drafts_without_run_merge_by_topic_within_scope() {
    let mut entries = Vec::new();
    let first = ContinuityCapsuleDraft {
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-1".to_string(),
        topic: "memory enhancement".to_string(),
        summary: "first pass".to_string(),
        ..Default::default()
    };
    let second = ContinuityCapsuleDraft {
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: "chat-1".to_string(),
        topic: "memory enhancement".to_string(),
        summary: "second pass".to_string(),
        outcome: "narrowed to continuity capsules".to_string(),
        status: ContinuityCapsuleStatus::Done,
        source: ContinuityCapsuleSource::TaskCompletion,
        ..Default::default()
    };
    let first_outcome = apply_continuity_capsule_drafts(&mut entries, &[first], 10);
    assert_eq!(first_outcome.upserted, 1);
    let second_outcome = apply_continuity_capsule_drafts(&mut entries, &[second], 20);
    assert_eq!(second_outcome.upserted, 1);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].status, ContinuityCapsuleStatus::Done);
    assert_eq!(entries[0].summary, "second pass");
    assert_eq!(entries[0].outcome, "narrowed to continuity capsules");
}

#[test]
fn continuity_capsule_recall_prefers_exact_topic_and_same_chat() {
    let store = StubStore {
        entries: vec![
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-1".to_string(),
                    source_chat_id: "chat-1".to_string(),
                    topic: "network setup".to_string(),
                    summary: "bring wifi up and verify route".to_string(),
                    source: ContinuityCapsuleSource::PostReplyMaintenance,
                    ..Default::default()
                },
                100,
            )
            .unwrap(),
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-1".to_string(),
                    source_chat_id: "chat-2".to_string(),
                    topic: "archive cleanup".to_string(),
                    summary: "compact old notes".to_string(),
                    status: ContinuityCapsuleStatus::Done,
                    ..Default::default()
                },
                90,
            )
            .unwrap(),
        ],
    };
    let (report, hits) =
        inspect_continuity_capsule_recall(ContinuityCapsuleRecallInspectionInput {
            store: &store,
            scope_kind: ContinuityCapsuleScopeKind::Chat,
            scope_id: "chat-1",
            preferred_chat_id: Some("chat-1"),
            query: "继续 network setup",
            summary_text: None,
            recent_messages: &[],
            max_chars: 400,
            now_secs: 120,
        });
    assert_eq!(report.selected_count, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].topic, "network setup");
    assert!(report.candidates[0]
        .score
        .reason_fragments
        .iter()
        .any(|reason| reason.contains("exact topic")));
}

#[test]
fn continuity_capsule_operator_summary_counts_status_and_source_distribution() {
    let store = StubStore {
        entries: vec![
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-1".to_string(),
                    source_chat_id: "chat-1".to_string(),
                    topic: "resume release work".to_string(),
                    summary: "continue validation".to_string(),
                    source: ContinuityCapsuleSource::PostReplyMaintenance,
                    status: ContinuityCapsuleStatus::Active,
                    ..Default::default()
                },
                120,
            )
            .unwrap(),
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-1".to_string(),
                    source_chat_id: "chat-1".to_string(),
                    topic: "close release work".to_string(),
                    outcome: "done".to_string(),
                    source: ContinuityCapsuleSource::TaskCompletion,
                    status: ContinuityCapsuleStatus::Done,
                    ..Default::default()
                },
                110,
            )
            .unwrap(),
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-2".to_string(),
                    source_chat_id: "chat-2".to_string(),
                    topic: "boundary carry".to_string(),
                    next_step: "pick up later".to_string(),
                    source: ContinuityCapsuleSource::BoundaryFlush,
                    status: ContinuityCapsuleStatus::Stale,
                    ..Default::default()
                },
                100,
            )
            .unwrap(),
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-3".to_string(),
                    source_chat_id: "chat-3".to_string(),
                    topic: "handoff state".to_string(),
                    next_step: "resume after handoff".to_string(),
                    source: ContinuityCapsuleSource::HandoffFlush,
                    status: ContinuityCapsuleStatus::Superseded,
                    ..Default::default()
                },
                90,
            )
            .unwrap(),
            continuity_capsule_from_draft(
                &ContinuityCapsuleDraft {
                    scope_kind: ContinuityCapsuleScopeKind::Chat,
                    scope_id: "chat-4".to_string(),
                    source_chat_id: "chat-4".to_string(),
                    topic: "reboot resume".to_string(),
                    next_step: "restore operator context".to_string(),
                    source: ContinuityCapsuleSource::RebootContinuity,
                    status: ContinuityCapsuleStatus::Active,
                    ..Default::default()
                },
                80,
            )
            .unwrap(),
        ],
    };

    let summary = build_continuity_capsule_operator_summary(&store).unwrap();

    assert_eq!(summary.total, 5);
    assert_eq!(summary.active, 2);
    assert_eq!(summary.done, 1);
    assert_eq!(summary.stale, 1);
    assert_eq!(summary.superseded, 1);
    assert_eq!(summary.post_reply, 1);
    assert_eq!(summary.task_completion, 1);
    assert_eq!(summary.boundary_flush, 1);
    assert_eq!(summary.handoff_flush, 1);
    assert_eq!(summary.reboot_continuity, 1);
    assert_eq!(summary.recent_capsules.len(), 4);
    assert!(summary
        .recent_capsules
        .iter()
        .all(|capsule| capsule.status != ContinuityCapsuleStatus::Superseded));
    assert_eq!(summary.recent_capsules[0].topic, "resume release work");
}

fn draft(scope: &str, run: &str, topic: &str) -> ContinuityCapsuleDraft {
    ContinuityCapsuleDraft {
        scope_id: scope.to_owned(),
        run_id: run.to_owned(),
        topic: topic.to_owned(),
        summary: "继续观测".to_owned(),
        ..Default::default()
    }
}

#[test]
fn identity_has_stable_run_and_topic_domains_and_uses_full_inputs() {
    let owner = |draft| continuity_capsule_from_draft(&draft, 10).unwrap();
    let run = owner(draft("chat-1", "run-1", "安装"));
    let topic = owner(draft("chat-1", "", "  RUN-1  "));
    assert_eq!(
        run.capsule_id,
        "cc-06d9d792f7c0e81cb96acecc3690aae83ec9f406b48376501a0fc361639468f1"
    );
    assert_eq!(
        topic.capsule_id,
        "cc-4d9c9df6de0ff65a70e110aab020560b01960b6a9abcd233beb4e1366ed7a854"
    );
    assert_eq!(
        topic.capsule_id,
        owner(draft("chat-1", "", "run   1")).capsule_id
    );
    assert_ne!(
        owner(draft("chat-1", "pump", "pump")).capsule_id,
        owner(draft("chat-1", "", "pump")).capsule_id
    );
    assert!(continuity_capsule_from_draft(&draft("chat-1", "", " ?!! "), 10).is_none());

    let common = "设备".repeat(110);
    let a = format!("{common}甲");
    let b = format!("{common}乙");
    let first = owner(draft(&a, &a, &a));
    assert_eq!(first.scope_id, a);
    assert_eq!(first.run_id, a);
    assert_ne!(first.capsule_id, owner(draft(&a, &b, &a)).capsule_id);
    assert_ne!(first.capsule_id, owner(draft(&b, &a, &a)).capsule_id);
    assert_ne!(
        owner(draft(&a, "", &a)).capsule_id,
        owner(draft(&a, "", &b)).capsule_id
    );
    assert_ne!(
        first.capsule_id,
        owner(ContinuityCapsuleDraft {
            scope_kind: ContinuityCapsuleScopeKind::Board,
            ..draft(&a, &a, &a)
        })
        .capsule_id
    );
    first.validate_key(&first.capsule_id).unwrap();
    let forged = ContinuityCapsule {
        run_id: b,
        ..first.clone()
    };
    assert!(forged.validate_key(&first.capsule_id).is_err());
}

#[test]
fn changes_retain_supersession_and_reject_concurrent_insertion_edit_or_removal() {
    let mut current = Vec::new();
    let untracked = draft("甲", "", "车轮维修");
    let other = draft("乙", "r1", "车轮维修");
    let (initial, _) = plan_continuity_capsules(&current, &[untracked, other], 20).unwrap();
    initial.apply_to(&mut current).unwrap();

    let next = draft("甲", "r1", "车轮维修");
    let (changes, outcome) =
        plan_continuity_capsules(&current, std::slice::from_ref(&next), 30).unwrap();
    assert_eq!(outcome.superseded, 1);
    assert_eq!(changes.upserts.len(), 2);
    assert!(changes.removals.is_empty());
    let mut reversed = current.clone();
    reversed.reverse();
    assert_eq!(
        (changes.clone(), outcome),
        plan_continuity_capsules(&reversed, &[next], 30).unwrap()
    );
    changes.apply_to(&mut reversed).unwrap();
    let old = reversed.iter().find(|c| c.run_id.is_empty()).unwrap();
    let new = reversed
        .iter()
        .find(|c| c.scope_id == "甲" && !c.run_id.is_empty())
        .unwrap();
    assert_eq!(old.status, ContinuityCapsuleStatus::Superseded);
    assert_eq!(new.supersedes, vec![old.capsule_id.clone()]);

    let mut inserted = current.clone();
    inserted.push(continuity_capsule_from_draft(&draft("丙", "r2", "测试"), 21).unwrap());
    let mut edited = current.clone();
    edited[0].summary = "并发写入".to_owned();
    let removed = current[..1].to_vec();
    for mut stale in [inserted, edited, removed] {
        let before = stale.clone();
        assert!(matches!(
            changes.apply_to(&mut stale),
            Err(crate::error::Error::Conflict { .. })
        ));
        assert_eq!(stale, before);
    }
}

#[test]
fn plans_govern_scope_and_global_capacity_and_age_done_records() {
    let mut drafts = Vec::new();
    for scope in 0..6 {
        for slot in 0..MAX_CONTINUITY_CAPSULES_PER_SCOPE {
            let mut d = draft(&format!("scope-{scope}"), &format!("r-{slot}"), "进度");
            d.observed_at = drafts.len() as u64 + 1;
            drafts.push(d);
        }
    }
    let (seed, _) = plan_continuity_capsules(&[], &drafts, 1).unwrap();
    let mut current = Vec::new();
    seed.apply_to(&mut current).unwrap();
    assert_eq!(current.len(), MAX_CONTINUITY_CAPSULES);
    let scoped = draft("scope-0", "new", "进度");
    let mut extra = draft("seventh", "", "归档待办");
    extra.status = ContinuityCapsuleStatus::Done;
    let (replace, _) = plan_continuity_capsules(&current, &[scoped.clone()], 200).unwrap();
    assert_eq!(replace.removals.len(), 1);
    let oldest = current
        .iter()
        .find(|c| c.scope_id == "scope-0" && c.run_id == "r-0")
        .unwrap();
    assert_eq!(replace.removals[0], oldest.capsule_id);
    replace.apply_to(&mut current).unwrap();

    let active = draft("seventh", "another-run", "新一轮");
    let (global, _) = plan_continuity_capsules(&current, &[active], 201).unwrap();
    assert_eq!(global.removals.len(), 1);
    assert_eq!(global.upserts.len(), 1);
    global.apply_to(&mut current).unwrap();
    assert_eq!(current.len(), MAX_CONTINUITY_CAPSULES);
    assert!(current.iter().any(|c| c.scope_id == "seventh"));

    let mut staged = Vec::new();
    let (single, _) = plan_continuity_capsules(&[], &[extra.clone(), scoped.clone()], 202).unwrap();
    for draft in [extra, scoped] {
        let (changes, _) = plan_continuity_capsules(&staged, &[draft], 202).unwrap();
        changes.apply_to(&mut staged).unwrap();
    }
    let mut all = Vec::new();
    single.apply_to(&mut all).unwrap();
    assert_eq!(staged, all);
    let (aged, _) =
        plan_continuity_capsules(&all, &[], 202 + CONTINUITY_CAPSULE_STALE_AFTER_SECS).unwrap();
    assert_eq!(aged.upserts.len(), 1);
    assert_eq!(aged.upserts[0].status, ContinuityCapsuleStatus::Stale);
}
