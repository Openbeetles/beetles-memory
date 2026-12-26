use std::collections::BTreeMap;
use std::sync::Mutex;

use bm_core::memory::{
    get_long_term_memory_control_detail, list_long_term_memory_control_page,
    plan_long_term_memory_control_mutation, plan_long_term_memory_governance_policy_mutation,
    plan_long_term_memory_owner_mutation, plan_long_term_memory_upsert, DerivedMemoryPlane,
    DerivedMemoryRef, LongTermControlOperation, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlDetailRequest, LongTermMemoryControlListRequest,
    LongTermMemoryControlMutationRequest, LongTermMemoryControlReadStore,
    LongTermMemoryControlWrite, LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryEntryPlan,
    LongTermMemoryKind, LongTermMemoryOwnerMutation, LongTermMemoryOwnerWrite, LongTermMemoryQuery,
    LongTermMemorySlot, LongTermMemorySourceScope, LongTermMemoryStaleHint, LongTermMemoryStore,
    MemoryGovernancePolicyMutation, MemoryGovernancePolicyMutationReport, MemoryGovernanceSelector,
    MemoryGovernanceSuppressionDuration, MemoryLongTermControlView, MemoryLongTermGovernancePolicy,
    MemoryLongTermMutation, MemoryLongTermSelector, MemoryLongTermTarget, MemoryPrivacyClass,
    MemorySubjectVisibilityPolicy, TranscriptEvidenceRef,
};
use bm_core::Result;

const NOW_SECS: u64 = 1_780_000_000;

#[test]
fn production_memory_api_does_not_export_writable_control_capabilities() {
    let core_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let memory_module =
        std::fs::read_to_string(core_root.join("src/memory/mod.rs")).expect("read memory/mod.rs");
    let mut control_module =
        std::fs::read_to_string(core_root.join("src/memory/long_term_control.rs"))
            .expect("read long_term_control.rs");
    for entry in std::fs::read_dir(core_root.join("src/memory/long_term_control"))
        .expect("read long_term_control dir")
    {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            control_module.push('\n');
            control_module.push_str(&std::fs::read_to_string(&path).expect("read control file"));
        }
    }
    let normalized_control: String = control_module
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let mut found_blocks = 0usize;
    for prefix in [
        "pub use long_term_control::{",
        "pub(crate) use long_term_control::{",
    ] {
        let mut rest = memory_module.as_str();
        while let Some(start) = rest.find(prefix) {
            let after = &rest[start + prefix.len()..];
            let exports = after
                .split("};")
                .next()
                .expect("closed long_term_control export block");
            found_blocks += 1;
            assert!(!exports.contains("apply_long_term_memory_control_mutation"));
            assert!(!exports.contains("apply_long_term_memory_governance_policy_mutation"));
            assert!(!exports.contains("LongTermMemoryControlStore"));
            rest = after;
        }
    }
    assert!(found_blocks >= 1, "long-term control export block missing");
    assert!(!normalized_control.contains("fn apply_long_term_memory_control_mutation"));
    assert!(!normalized_control.contains("fn apply_long_term_memory_governance_policy_mutation"));
}

#[derive(Default)]
struct InMemoryLongTermStore {
    entries: Mutex<BTreeMap<String, LongTermMemoryEntry>>,
}

impl InMemoryLongTermStore {
    fn seed(&self, draft: LongTermMemoryDraft) -> String {
        let id = draft.stable_id().expect("stable id");
        self.upsert_many(&[draft], NOW_SECS)
            .expect("seed long term");
        id
    }
}

impl LongTermMemoryStore for InMemoryLongTermStore {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], now_secs: u64) -> Result<usize> {
        let mut entries = self.entries.lock().expect("entries lock");
        let mut changed = 0usize;
        for draft in drafts {
            let id = draft.stable_id().expect("stable id");
            match plan_long_term_memory_upsert(entries.get(&id), draft, now_secs, None) {
                LongTermMemoryEntryPlan::Created(entry)
                | LongTermMemoryEntryPlan::Updated(entry) => {
                    entries.insert(id, entry);
                    changed += 1;
                }
                LongTermMemoryEntryPlan::Noop => {}
                LongTermMemoryEntryPlan::Rejected(reason) => panic!("rejected draft: {reason:?}"),
            }
        }
        Ok(changed)
    }

    fn create_exact_owner(&self, entry: &LongTermMemoryEntry) -> Result<()> {
        let mut entries = self.entries.lock().expect("entries lock");
        if entries.contains_key(&entry.id) {
            panic!("exact owner already exists: {}", entry.id);
        }
        entries.insert(entry.id.clone(), entry.clone());
        Ok(())
    }

    fn mutate_owner(
        &self,
        id: &str,
        mutation: &LongTermMemoryOwnerMutation,
        now_secs: u64,
    ) -> Result<LongTermMemoryEntryPlan> {
        let mut entries = self.entries.lock().expect("entries lock");
        let existing = entries.get(id).expect("owner record").clone();
        let plan = plan_long_term_memory_owner_mutation(&existing, mutation, now_secs);
        if let LongTermMemoryEntryPlan::Updated(entry) = &plan {
            entries.insert(id.to_string(), entry.clone());
        }
        Ok(plan)
    }

    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let query = query.trim().to_lowercase();
        let mut entries = self
            .entries
            .lock()
            .expect("entries lock")
            .values()
            .filter(|entry| {
                (query.is_empty()
                    || entry.topic.to_lowercase().contains(&query)
                    || entry.content.to_lowercase().contains(&query))
                    && source_chat_id
                        .map(|chat_id| entry.source_chat_id.as_deref() == Some(chat_id))
                        .unwrap_or(true)
            })
            .cloned()
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(self.entries.lock().expect("entries lock").get(id).cloned())
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let mut entries = self
            .entries
            .lock()
            .expect("entries lock")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn delete(&self, id: &str) -> Result<bool> {
        Ok(self
            .entries
            .lock()
            .expect("entries lock")
            .remove(id)
            .is_some())
    }

    fn delete_slot(&self, slot: &LongTermMemorySlot) -> Result<bool> {
        let Some(id) = slot.stable_id() else {
            return Ok(false);
        };
        self.delete(&id)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.entries.lock().expect("entries lock").len())
    }
}

struct ReadOnlyLongTermView<'a>(&'a InMemoryLongTermStore);

impl bm_core::memory::LongTermMemoryReadStore for ReadOnlyLongTermView<'_> {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        LongTermMemoryStore::recall(self.0, query, source_chat_id, limit)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        LongTermMemoryStore::get(self.0, id)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        LongTermMemoryStore::list(self.0, limit)
    }

    fn count(&self) -> Result<usize> {
        LongTermMemoryStore::count(self.0)
    }
}

#[derive(Default)]
struct InMemoryControlStore {
    revision_intents: Mutex<Vec<bm_core::memory::LongTermMemoryControlRevisionIntent>>,
    tombstones: Mutex<BTreeMap<String, bm_core::memory::LongTermMemoryTombstone>>,
    policies: Mutex<BTreeMap<String, MemoryLongTermGovernancePolicy>>,
    audits: Mutex<Vec<LongTermMemoryControlAuditEvent>>,
}

impl LongTermMemoryControlReadStore for InMemoryControlStore {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::LongTermMemoryControlRevision>> {
        let _ = (record_id, limit);
        Ok(Vec::new())
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<bm_core::memory::LongTermMemoryTombstone>> {
        Ok(self
            .tombstones
            .lock()
            .expect("tombstones lock")
            .get(record_id)
            .cloned())
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::LongTermMemoryTombstone>> {
        let mut tombstones = self
            .tombstones
            .lock()
            .expect("tombstones lock")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        tombstones.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        tombstones.truncate(limit);
        Ok(tombstones)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        let mut policies = self
            .policies
            .lock()
            .expect("policies lock")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        policies.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        policies.truncate(limit);
        Ok(policies)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        let mut audits = self.audits.lock().expect("audits lock").clone();
        audits.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        audits.truncate(limit);
        Ok(audits)
    }
}

impl InMemoryControlStore {
    fn put_long_term_control_revision_intent(
        &self,
        revision: &bm_core::memory::LongTermMemoryControlRevisionIntent,
    ) -> Result<()> {
        self.revision_intents
            .lock()
            .expect("revision intents lock")
            .push(revision.clone());
        Ok(())
    }

    fn put_long_term_control_tombstone(
        &self,
        tombstone: &bm_core::memory::LongTermMemoryTombstone,
    ) -> Result<()> {
        self.tombstones
            .lock()
            .expect("tombstones lock")
            .insert(tombstone.record_id.clone(), tombstone.clone());
        Ok(())
    }

    fn put_long_term_governance_policy(
        &self,
        policy: &MemoryLongTermGovernancePolicy,
    ) -> Result<()> {
        self.policies
            .lock()
            .expect("policies lock")
            .insert(policy.policy_id.clone(), policy.clone());
        Ok(())
    }

    fn delete_long_term_governance_policy(&self, policy_id: &str) -> Result<bool> {
        Ok(self
            .policies
            .lock()
            .expect("policies lock")
            .remove(policy_id)
            .is_some())
    }

    fn put_long_term_control_audit(&self, event: &LongTermMemoryControlAuditEvent) -> Result<()> {
        self.audits.lock().expect("audits lock").push(event.clone());
        Ok(())
    }
}

fn apply_long_term_memory_control_mutation(
    store: &InMemoryLongTermStore,
    control: &InMemoryControlStore,
    request: LongTermMemoryControlMutationRequest,
) -> Result<bm_core::memory::MemoryLongTermMutationReport> {
    let plan =
        plan_long_term_memory_control_mutation(store, &ReadOnlyControlView(control), request)?;
    for write in plan.owner_writes {
        match write {
            LongTermMemoryOwnerWrite::Put(entry) => {
                let entry = *entry;
                store
                    .entries
                    .lock()
                    .expect("entries lock")
                    .insert(entry.id.clone(), entry);
            }
            LongTermMemoryOwnerWrite::Delete { record_id } => {
                store
                    .entries
                    .lock()
                    .expect("entries lock")
                    .remove(&record_id);
            }
        }
    }
    apply_control_writes(control, plan.control_writes)?;
    Ok(plan.report)
}

fn policy_identity(
    operation: bm_core::memory::LongTermControlOperation,
    time: u64,
) -> bm_core::memory::MemoryMutationOperationIdentity {
    bm_core::memory::MemoryMutationOperationIdentity::new(
        format!("policy-{time}"),
        "space-user",
        "agent:assistant-main",
        "agent:assistant-main",
        bm_core::memory::MemoryMutationOperationKind::LongTermControl { operation },
    )
    .unwrap()
}

fn apply_long_term_memory_governance_policy_mutation(
    control: &InMemoryControlStore,
    operation: MemoryGovernancePolicyMutation,
    reason: String,
    dry_run: bool,
    now_secs: u64,
) -> Result<MemoryGovernancePolicyMutationReport> {
    let plan = plan_long_term_memory_governance_policy_mutation(
        &ReadOnlyControlView(control),
        operation.clone(),
        &policy_identity(operation.control_operation(), now_secs),
        reason,
        dry_run,
        now_secs,
    )?;
    apply_control_writes(control, plan.control_writes)?;
    Ok(plan.report)
}

fn apply_control_writes(
    control: &InMemoryControlStore,
    writes: Vec<LongTermMemoryControlWrite>,
) -> Result<()> {
    for write in writes {
        match write {
            LongTermMemoryControlWrite::PutRevisionIntent(revision) => {
                control.put_long_term_control_revision_intent(&revision)?;
            }
            LongTermMemoryControlWrite::PutTombstone(tombstone) => {
                control.put_long_term_control_tombstone(&tombstone)?;
            }
            LongTermMemoryControlWrite::PutGovernancePolicy(policy) => {
                control.put_long_term_governance_policy(&policy)?;
            }
            LongTermMemoryControlWrite::DeleteGovernancePolicy { policy_id, .. } => {
                control.delete_long_term_governance_policy(&policy_id)?;
            }
            LongTermMemoryControlWrite::AppendAudit(event) => {
                control.put_long_term_control_audit(&event)?;
            }
        }
    }
    Ok(())
}

struct ReadOnlyControlView<'a>(&'a InMemoryControlStore);

impl LongTermMemoryControlReadStore for ReadOnlyControlView<'_> {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::LongTermMemoryControlRevision>> {
        self.0.list_long_term_control_revisions(record_id, limit)
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<bm_core::memory::LongTermMemoryTombstone>> {
        self.0.get_long_term_control_tombstone(record_id)
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::LongTermMemoryTombstone>> {
        self.0.list_long_term_control_tombstones(limit)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        self.0.list_long_term_governance_policies(limit)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        self.0.list_long_term_control_audit(limit)
    }
}

fn draft(kind: LongTermMemoryKind, topic: &str, content: &str) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: topic.to_string(),
        content: content.to_string(),
        keywords: vec![topic.to_string()],
        source_chat_id: Some("conversation-a".to_string()),
        source_type: None,
        source_scope: Some(LongTermMemorySourceScope::User),
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: bm_core::memory::LongTermMemoryProvenance {
            source_authority: bm_core::memory::MemoryEvidenceAuthority::UserAsserted,
            semantic_judgment_source: None,
        },
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![transcript_ref().display_citation()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(NOW_SECS - 10),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    }
}

fn transcript_ref() -> TranscriptEvidenceRef {
    transcript_ref_for("turn-1", Some("message-1"))
}

fn transcript_ref_for(turn_id: &str, message_id: Option<&str>) -> TranscriptEvidenceRef {
    TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: "space-user".to_string(),
        channel_id: "chat".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: turn_id.to_string(),
        message_id: message_id.map(str::to_string),
        subject_id: None,
        authority: None,
    }
}

fn draft_with_ref(
    kind: LongTermMemoryKind,
    topic: &str,
    content: &str,
    evidence_ref: TranscriptEvidenceRef,
) -> LongTermMemoryDraft {
    let mut draft = draft(kind, topic, content);
    draft.supporting_citations = vec![evidence_ref.display_citation()];
    draft
}

fn derived_ref(record_id: &str) -> DerivedMemoryRef {
    DerivedMemoryRef {
        plane: DerivedMemoryPlane::LongTerm,
        store_key: record_id.to_string(),
        subject_id: Some("subject-human".to_string()),
        source: transcript_ref(),
        created_at: NOW_SECS,
    }
}

#[test]
fn control_planner_returns_write_intent_without_mutating_read_stores() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let record_id = store.seed(draft(
        LongTermMemoryKind::Preference,
        "preferred-editor",
        "The user prefers Helix for quick terminal edits.",
    ));
    let before = store.get(&record_id).expect("read before").expect("record");

    let plan = plan_long_term_memory_control_mutation(
        &ReadOnlyLongTermView(&store),
        &ReadOnlyControlView(&control),
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: draft(
                    LongTermMemoryKind::Preference,
                    "preferred-editor",
                    "The user prefers Neovim for quick terminal edits.",
                ),
            },
            reason: "user_corrected_preference".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 1,
        },
    )
    .expect("control plan");

    assert!(plan.report.accepted);
    assert_eq!(plan.owner_writes.len(), 1);
    assert_eq!(plan.control_writes.len(), 2);
    assert_eq!(store.get(&record_id).unwrap(), Some(before));
    assert!(control.revision_intents.lock().unwrap().is_empty());
    assert!(control.tombstones.lock().unwrap().is_empty());
    assert!(control.policies.lock().unwrap().is_empty());
    assert!(control.audits.lock().unwrap().is_empty());
}

#[test]
fn control_planner_rejects_subject_scoped_factual_owner() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let error = plan_long_term_memory_control_mutation(
        &ReadOnlyLongTermView(&store),
        &ReadOnlyControlView(&control),
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Delete {
                target: MemoryLongTermTarget::RecordId("missing-record".to_string()),
            },
            reason: "invalid_subject_owner".to_string(),
            dry_run: false,
            factual_owner_id: "agent:alpha".to_string(),
            actor_subject_id: Some("agent:alpha".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 1,
        },
    )
    .expect_err("subject-scoped factual owner must fail closed");

    assert!(error.to_string().contains("factual owner"));
}

#[test]
fn governance_planner_returns_write_intent_without_mutating_read_store() {
    let control = InMemoryControlStore::default();
    let plan = plan_long_term_memory_governance_policy_mutation(
        &ReadOnlyControlView(&control),
        MemoryGovernancePolicyMutation::Pause {
            selector: MemoryGovernanceSelector {
                memory_space_id: Some("space-user".to_string()),
                subject_id: Some("agent:assistant-main".to_string()),
                kind: Some(LongTermMemoryKind::Preference),
                topic_pattern: Some("temporary-*".to_string()),
                source_chat_id: None,
                source_scope: None,
            },
            expires_at: None,
        },
        &policy_identity(
            bm_core::memory::LongTermControlOperation::PolicyPause,
            NOW_SECS + 2,
        ),
        "pause_temporary_preference_memory".to_string(),
        false,
        NOW_SECS + 2,
    )
    .expect("governance plan");

    assert!(plan.report.accepted);
    assert_eq!(plan.control_writes.len(), 2);
    assert!(control.policies.lock().unwrap().is_empty());
    assert!(control.audits.lock().unwrap().is_empty());
}

#[test]
fn list_and_detail_return_active_records_with_evidence_and_cursor() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let read_control = ReadOnlyControlView(&control);
    let first_id = store.seed(draft(
        LongTermMemoryKind::Preference,
        "preferred-editor",
        "The user prefers Helix for quick terminal edits.",
    ));
    store.seed(draft(
        LongTermMemoryKind::Project,
        "release-gate",
        "The user expects release gates before handoff.",
    ));

    let page = list_long_term_memory_control_page(
        &store,
        &read_control,
        LongTermMemoryControlListRequest {
            query: LongTermMemoryQuery {
                kind: Some(LongTermMemoryKind::Preference),
                limit: 10,
                ..LongTermMemoryQuery::default()
            },
            cursor: None,
            limit: 1,
            view: MemoryLongTermControlView::HostUi,
        },
    )
    .expect("list report");

    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].record.id, first_id);
    assert!(page.records[0].record.source_chat_id.is_none());
    assert!(page.records[0].record.supporting_citations.is_empty());
    assert!(!page.records[0].evidence_summary.contains("transcript:"));
    assert_eq!(page.records[0].transcript_refs, vec![transcript_ref()]);
    assert!(page.next_cursor.is_none());

    let detail = get_long_term_memory_control_detail(
        &store,
        &read_control,
        LongTermMemoryControlDetailRequest {
            target: MemoryLongTermTarget::RecordId(first_id.clone()),
            view: MemoryLongTermControlView::HostUi,
        },
    )
    .expect("detail report");
    let detail_record = detail.record.expect("detail record");
    assert!(detail_record.content.contains("Helix"));
    assert!(detail_record.source_chat_id.is_none());
    assert!(detail_record.supporting_citations.is_empty());
    assert_eq!(detail.transcript_refs, vec![transcript_ref()]);

    let raw_detail = get_long_term_memory_control_detail(
        &store,
        &read_control,
        LongTermMemoryControlDetailRequest {
            target: MemoryLongTermTarget::RecordId(first_id),
            view: MemoryLongTermControlView::RawOwner,
        },
    )
    .expect("raw owner detail");
    let raw_record = raw_detail.record.expect("raw detail record");
    assert_eq!(raw_record.source_chat_id.as_deref(), Some("conversation-a"));
    assert_eq!(
        raw_record.supporting_citations,
        vec![transcript_ref().display_citation()]
    );
}

#[test]
fn correct_preserves_source_lineage_and_increments_owner_revision() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let record_id = store.seed(draft(
        LongTermMemoryKind::Preference,
        "preferred-editor",
        "The user prefers Helix for quick terminal edits.",
    ));

    let report = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: draft(
                    LongTermMemoryKind::Preference,
                    "preferred-editor",
                    "The user prefers Neovim for quick terminal edits.",
                ),
            },
            reason: "user_corrected_preference".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 1,
        },
    )
    .expect("correct report");

    assert!(report.accepted);
    assert_eq!(report.affected_records.len(), 1);
    assert_eq!(report.affected_records[0].record_id, record_id);
    assert_eq!(report.affected_records[0].previous_owner_revision, 1);
    assert_eq!(report.affected_records[0].new_owner_revision, Some(2));
    assert_eq!(report.affected_records[0].previous_source_revision, Some(1));
    assert_eq!(report.affected_records[0].new_source_revision, Some(1));
    let corrected = store.get(&record_id).expect("read").expect("corrected");
    assert_eq!(corrected.source_revision, Some(1));
    assert_eq!(corrected.owner_revision, 2);
    assert!(corrected.content.contains("Neovim"));
    assert_eq!(control.revision_intents.lock().unwrap().len(), 1);
    assert!(report.audit_event_id.is_some());
}

#[test]
fn unchanged_explicit_correct_advances_a_correction_revision_while_other_controls_are_noop() {
    for operation_name in ["correct", "mark_stale", "change_privacy", "change_scope"] {
        let store = InMemoryLongTermStore::default();
        let control = InMemoryControlStore::default();
        let original = draft(
            LongTermMemoryKind::Preference,
            "preferred-editor",
            "The user prefers Helix for quick terminal edits.",
        );
        let record_id = store.seed(original.clone());
        let operation = match operation_name {
            "correct" => MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: original,
            },
            "mark_stale" => MemoryLongTermMutation::MarkStale {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                stale_hint: LongTermMemoryStaleHint::None,
            },
            "change_privacy" => MemoryLongTermMutation::ChangePrivacy {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                privacy: MemoryPrivacyClass::SharedWithSubject,
            },
            "change_scope" => MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                source_scope: LongTermMemorySourceScope::User,
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            },
            _ => unreachable!(),
        };

        let report = apply_long_term_memory_control_mutation(
            &store,
            &control,
            LongTermMemoryControlMutationRequest {
                operation,
                reason: "same value".to_string(),
                dry_run: false,
                factual_owner_id: "space-user".to_string(),
                actor_subject_id: Some("subject-human".to_string()),
                memory_space_id: Some("space-user".to_string()),
                now_secs: NOW_SECS + 1,
            },
        )
        .expect("noop report");

        assert!(report.accepted, "{operation_name}");
        assert_eq!(
            report.affected_records.is_empty(),
            operation_name != "correct",
            "{operation_name}"
        );
        assert_eq!(
            store.get(&record_id).unwrap().unwrap().owner_revision,
            if operation_name == "correct" { 2 } else { 1 },
            "{operation_name}"
        );
        let expected_control_writes = usize::from(operation_name == "correct");
        assert_eq!(
            control.revision_intents.lock().unwrap().len(),
            expected_control_writes,
            "{operation_name}"
        );
        assert_eq!(
            control.audits.lock().unwrap().len(),
            expected_control_writes,
            "{operation_name}"
        );
    }
}

#[test]
fn supersede_and_delete_create_tombstones_and_exclude_old_records() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let old_id = store.seed(draft(
        LongTermMemoryKind::Project,
        "release-gate",
        "The user accepts manual smoke tests as release gate.",
    ));

    let supersede = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Supersede {
                target: MemoryLongTermTarget::RecordId(old_id.clone()),
                replacement: draft(
                    LongTermMemoryKind::Project,
                    "release-gate-v2",
                    "The user expects automated gates plus manual smoke before release.",
                ),
            },
            reason: "project_process_changed".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 2,
        },
    )
    .expect("supersede");

    assert!(supersede.accepted);
    assert!(store.get(&old_id).unwrap().is_none());
    assert_eq!(supersede.tombstones[0].record_id, old_id);
    assert!(control
        .get_long_term_control_tombstone(&old_id)
        .unwrap()
        .is_some());

    let new_id = draft(
        LongTermMemoryKind::Project,
        "release-gate-v2",
        "The user expects automated gates plus manual smoke before release.",
    )
    .stable_id()
    .unwrap();
    let delete = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Delete {
                target: MemoryLongTermTarget::RecordId(new_id.clone()),
            },
            reason: "user_deleted_project_memory".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 3,
        },
    )
    .expect("delete");

    assert!(delete.accepted);
    assert!(store.get(&new_id).unwrap().is_none());
    assert!(store.recall("release", None, 10).unwrap().is_empty());
    assert_eq!(
        control.list_long_term_control_tombstones(10).unwrap().len(),
        2
    );

    let deleted_detail = get_long_term_memory_control_detail(
        &store,
        &control,
        LongTermMemoryControlDetailRequest {
            target: MemoryLongTermTarget::RecordId(new_id.clone()),
            view: MemoryLongTermControlView::HostUi,
        },
    )
    .expect("deleted detail");
    assert!(deleted_detail.record.is_none());
    assert!(deleted_detail.revisions.is_empty());
    let tombstone = deleted_detail.tombstone.expect("shared owner tombstone");
    assert_eq!(tombstone.record_id, new_id);
    assert_eq!(tombstone.memory_space_id, "space-user");
    assert_eq!(tombstone.factual_owner_id, "space-user");
    assert_eq!(tombstone.actor_subject_id.as_deref(), Some("subject-human"));
    assert!(deleted_detail.transcript_refs.is_empty());
}

#[test]
fn forget_by_query_requires_preview_confirmation_before_destructive_change() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    store.seed(draft(
        LongTermMemoryKind::Relationship,
        "person-alex",
        "The user collaborates with Alex on launch planning.",
    ));

    let rejected = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ForgetByQuery {
                selector: MemoryLongTermSelector {
                    query: LongTermMemoryQuery {
                        topic: Some("person-alex".to_string()),
                        limit: 10,
                        ..LongTermMemoryQuery::default()
                    },
                    evidence_ref: None,
                },
                confirmation_token: None,
            },
            reason: "user_requested_forget_person".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 4,
        },
    )
    .expect("forget rejected report");

    assert!(!rejected.accepted);
    assert!(rejected
        .policy_decision
        .reason
        .contains("confirmation_required"));
    assert_eq!(store.count().unwrap(), 1);

    let preview = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ForgetByQuery {
                selector: MemoryLongTermSelector {
                    query: LongTermMemoryQuery {
                        topic: Some("person-alex".to_string()),
                        limit: 10,
                        ..LongTermMemoryQuery::default()
                    },
                    evidence_ref: None,
                },
                confirmation_token: None,
            },
            reason: "user_requested_forget_person".to_string(),
            dry_run: true,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 5,
        },
    )
    .expect("forget preview");

    assert!(preview.dry_run);
    assert!(!preview.accepted);
    assert_eq!(preview.target_report.resolved_count, 1);
    assert!(preview.policy_decision.confirmation_token.is_some());
    assert_eq!(store.count().unwrap(), 1);
}

#[test]
fn forget_by_query_evidence_ref_narrows_bulk_target() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let first_ref = transcript_ref_for("turn-a", Some("message-a"));
    let second_ref = transcript_ref_for("turn-b", Some("message-b"));
    let first_id = store.seed(draft_with_ref(
        LongTermMemoryKind::Preference,
        "temporary-tone",
        "The user temporarily wants terse answers.",
        first_ref,
    ));
    let second_id = store.seed(draft_with_ref(
        LongTermMemoryKind::Preference,
        "temporary-format",
        "The user temporarily wants bullet answers.",
        second_ref.clone(),
    ));
    let selector = MemoryLongTermSelector {
        query: LongTermMemoryQuery {
            kind: Some(LongTermMemoryKind::Preference),
            limit: 10,
            ..LongTermMemoryQuery::default()
        },
        evidence_ref: Some(second_ref),
    };

    let preview = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ForgetByQuery {
                selector: selector.clone(),
                confirmation_token: None,
            },
            reason: "preview_forget_only_second_evidence".to_string(),
            dry_run: true,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 6,
        },
    )
    .expect("forget preview by evidence");

    assert_eq!(
        preview.target_report.resolved_record_ids,
        vec![second_id.clone()]
    );
    let token = preview
        .policy_decision
        .confirmation_token
        .clone()
        .expect("confirmation token");

    let applied = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ForgetByQuery {
                selector,
                confirmation_token: Some(token),
            },
            reason: "forget_only_second_evidence".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 7,
        },
    )
    .expect("forget by evidence");

    assert!(applied.accepted);
    assert_eq!(applied.affected_records[0].record_id, second_id);
    assert!(store.get(&first_id).unwrap().is_some());
    assert!(store.get(&second_id).unwrap().is_none());
}

#[test]
fn change_scope_persists_subject_visibility_and_owner_revision_without_host_role_names() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let record_id = store.seed(draft(
        LongTermMemoryKind::Preference,
        "private-output-style",
        "The user prefers terse engineering updates in private work.",
    ));

    let report = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::TranscriptDerivedRef(derived_ref(&record_id)),
                source_scope: LongTermMemorySourceScope::User,
                subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                    "agent:assistant-main".to_string(),
                    "subject-human".to_string(),
                ]),
            },
            reason: "user_limited_subject_visibility".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 6,
        },
    )
    .expect("change scope");

    assert!(report.accepted);
    assert_eq!(
        report.projection_impact.subject_visibility,
        Some(MemorySubjectVisibilityPolicy::OnlySubjects(vec![
            "agent:assistant-main".to_string(),
            "subject-human".to_string()
        ]))
    );
    assert_ne!(
        report.affected_records[0].previous_digest,
        report.affected_records[0]
            .new_digest
            .as_deref()
            .expect("policy-only successor digest"),
        "a policy-only owner mutation must change the governed owner digest"
    );
    let persisted = store
        .get(&record_id)
        .expect("read changed owner")
        .expect("persisted changed owner");
    assert_eq!(persisted.owner_revision, 2);
    assert_eq!(persisted.source_scope, LongTermMemorySourceScope::User);
    assert_eq!(
        persisted.subject_visibility,
        MemorySubjectVisibilityPolicy::OnlySubjects(vec![
            "agent:assistant-main".to_string(),
            "subject-human".to_string()
        ])
    );
    let rendered = format!("{report:?}");
    assert!(!rendered.contains("CEO"));
    assert!(!rendered.contains("BOSS"));
    assert!(!rendered.contains("财务总监"));
}

#[test]
fn supersede_inherits_restricted_subject_visibility_without_implicit_widening() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let mut predecessor_draft = draft(
        LongTermMemoryKind::Project,
        "restricted-release-gate",
        "Only agent-a may recall the restricted release gate.",
    );
    predecessor_draft.provenance = bm_core::memory::LongTermMemoryProvenance {
        source_authority: bm_core::memory::MemoryEvidenceAuthority::ModelInferred,
        semantic_judgment_source: Some(
            bm_core::memory::MemorySemanticJudgmentSource::LlmGovernance,
        ),
    };
    let old_id = store.seed(predecessor_draft);
    let restricted = MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".to_string()]);

    let scoped = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(old_id.clone()),
                source_scope: LongTermMemorySourceScope::User,
                subject_visibility: restricted.clone(),
            },
            reason: "restrict predecessor".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 2,
        },
    )
    .expect("restrict predecessor");
    assert!(scoped.accepted, "{scoped:#?}");
    let predecessor_provenance = store
        .get(&old_id)
        .expect("restricted predecessor read")
        .expect("restricted predecessor")
        .provenance;

    let replacement = draft(
        LongTermMemoryKind::Project,
        "restricted-release-gate-v2",
        "The successor remains restricted to agent-a.",
    );
    let successor_id = replacement.stable_id().expect("successor id");
    let supersede = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Supersede {
                target: MemoryLongTermTarget::RecordId(old_id.clone()),
                replacement,
            },
            reason: "replace without widening visibility".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 3,
        },
    )
    .expect("supersede restricted owner");

    assert!(supersede.accepted, "{supersede:#?}");
    assert_eq!(
        supersede.projection_impact.subject_visibility,
        Some(restricted.clone())
    );
    assert!(store.get(&old_id).expect("old owner read").is_none());
    let successor = store
        .get(&successor_id)
        .expect("successor read")
        .expect("successor owner");
    assert_eq!(successor.owner_revision, 1);
    assert_eq!(successor.subject_visibility, restricted);
    assert_eq!(successor.provenance, predecessor_provenance);
    assert_eq!(successor.last_confirmed_at, None);
    let predecessor_tombstone = control
        .get_long_term_control_tombstone(&old_id)
        .expect("tombstone read")
        .expect("restricted predecessor tombstone");
    assert_eq!(predecessor_tombstone.last_owner_revision, 2);
    assert_eq!(predecessor_tombstone.subject_visibility, restricted);
}

#[test]
fn supersede_rejects_an_existing_successor_without_owner_or_control_writes() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let predecessor_id = store.seed(draft(
        LongTermMemoryKind::Project,
        "existing-successor-predecessor",
        "The predecessor is governed independently.",
    ));
    let successor_draft = draft(
        LongTermMemoryKind::Project,
        "existing-successor",
        "The already-existing owner cannot be adopted as a supersede successor.",
    );
    let successor_id = store.seed(successor_draft.clone());
    let predecessor_before = store
        .get(&predecessor_id)
        .expect("predecessor read")
        .expect("predecessor");
    let successor_before = store
        .get(&successor_id)
        .expect("successor read")
        .expect("successor");

    let plan = plan_long_term_memory_control_mutation(
        &store,
        &ReadOnlyControlView(&control),
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Supersede {
                target: MemoryLongTermTarget::RecordId(predecessor_id.clone()),
                replacement: successor_draft,
            },
            reason: "existing owner must not be adopted".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 4,
        },
    )
    .expect("plan conflicting supersede");

    assert!(!plan.report.accepted, "{:#?}", plan.report);
    assert_eq!(
        plan.report.policy_decision.reason,
        "replacement_owner_already_exists"
    );
    assert!(plan.owner_writes.is_empty(), "{:#?}", plan.owner_writes);
    assert!(plan.control_writes.is_empty(), "{:#?}", plan.control_writes);
    assert_eq!(
        store.get(&predecessor_id).expect("predecessor after"),
        Some(predecessor_before)
    );
    assert_eq!(
        store.get(&successor_id).expect("successor after"),
        Some(successor_before)
    );
}

#[test]
fn terminal_planner_rejects_a_noncanonical_persisted_visibility_without_writes() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let record_id = store.seed(draft(
        LongTermMemoryKind::Project,
        "invalid-terminal-visibility",
        "A malformed persisted policy must never enter a terminal control closure.",
    ));
    store
        .entries
        .lock()
        .expect("entries lock")
        .get_mut(&record_id)
        .expect("seeded owner")
        .subject_visibility = MemorySubjectVisibilityPolicy::OnlySubjects(Vec::new());

    let error = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Delete {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
            },
            reason: "invalid policy must fail closed".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 9,
        },
    )
    .expect_err("noncanonical terminal policy must be rejected");

    assert_eq!(error.stage(), "long_term_subject_visibility");
    assert!(store.get(&record_id).expect("owner read").is_some());
    assert!(control.revision_intents.lock().unwrap().is_empty());
    assert!(control.tombstones.lock().unwrap().is_empty());
    assert!(control.audits.lock().unwrap().is_empty());
}

#[test]
fn non_scope_owner_mutation_reports_match_the_persisted_restricted_policy() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let original = draft(
        LongTermMemoryKind::Preference,
        "restricted-owner-report",
        "The restricted owner starts with one governed value.",
    );
    let record_id = store.seed(original.clone());
    let restricted = MemorySubjectVisibilityPolicy::OnlySubjects(vec!["agent-a".to_string()]);
    let request = |operation, now_secs| LongTermMemoryControlMutationRequest {
        operation,
        reason: "restricted owner mutation must report exact policy".to_string(),
        dry_run: false,
        factual_owner_id: "space-user".to_string(),
        actor_subject_id: Some("subject-human".to_string()),
        memory_space_id: Some("space-user".to_string()),
        now_secs,
    };

    let scoped = apply_long_term_memory_control_mutation(
        &store,
        &control,
        request(
            MemoryLongTermMutation::ChangeScope {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                source_scope: LongTermMemorySourceScope::User,
                subject_visibility: restricted.clone(),
            },
            NOW_SECS + 1,
        ),
    )
    .expect("restrict owner");
    assert!(scoped.accepted, "{scoped:#?}");

    let mut correction = original;
    correction.content = "The restricted owner has a corrected governed value.".to_string();
    correction.subject_visibility = restricted.clone();
    for (operation, now_secs) in [
        (
            MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: correction,
            },
            NOW_SECS + 2,
        ),
        (
            MemoryLongTermMutation::MarkStale {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                stale_hint: LongTermMemoryStaleHint::ReviewBeforeUse,
            },
            NOW_SECS + 3,
        ),
        (
            MemoryLongTermMutation::ChangePrivacy {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                privacy: MemoryPrivacyClass::PublicRuntime,
            },
            NOW_SECS + 4,
        ),
    ] {
        let report =
            apply_long_term_memory_control_mutation(&store, &control, request(operation, now_secs))
                .expect("mutate restricted owner");
        assert!(report.accepted, "{report:#?}");
        assert_eq!(
            report.projection_impact.subject_visibility,
            Some(restricted.clone())
        );
        assert_eq!(
            store
                .get(&record_id)
                .expect("read restricted owner")
                .expect("restricted owner")
                .subject_visibility,
            restricted
        );
    }
}

#[test]
fn privacy_transition_requires_the_explicit_control_operation() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let original = draft(
        LongTermMemoryKind::Preference,
        "privacy-transition",
        "Keep this memory subject-scoped until explicitly governed.",
    );
    let record_id = store.seed(original.clone());
    let mut implicit = original;
    implicit.privacy = MemoryPrivacyClass::PublicRuntime;

    let rejected = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::Correct {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                replacement: implicit,
            },
            reason: "ordinary correction must not broaden visibility".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 8,
        },
    )
    .expect("rejected privacy correction");
    assert!(!rejected.accepted);
    assert_eq!(
        rejected.policy_decision.reason,
        "privacy_transition_requires_change_privacy"
    );
    assert_eq!(
        store.get(&record_id).unwrap().unwrap().privacy,
        MemoryPrivacyClass::SharedWithSubject
    );

    let changed = apply_long_term_memory_control_mutation(
        &store,
        &control,
        LongTermMemoryControlMutationRequest {
            operation: MemoryLongTermMutation::ChangePrivacy {
                target: MemoryLongTermTarget::RecordId(record_id.clone()),
                privacy: MemoryPrivacyClass::PublicRuntime,
            },
            reason: "owner explicitly approved public runtime visibility".to_string(),
            dry_run: false,
            factual_owner_id: "space-user".to_string(),
            actor_subject_id: Some("subject-human".to_string()),
            memory_space_id: Some("space-user".to_string()),
            now_secs: NOW_SECS + 9,
        },
    )
    .expect("explicit privacy transition");
    assert!(changed.accepted);
    assert_eq!(changed.operation, "change_privacy");
    assert_eq!(
        store.get(&record_id).unwrap().unwrap().privacy,
        MemoryPrivacyClass::PublicRuntime
    );
    let revision = control
        .revision_intents
        .lock()
        .unwrap()
        .iter()
        .find(|revision| revision.operation == LongTermControlOperation::ChangePrivacy)
        .cloned()
        .expect("change privacy revision");
    assert_eq!(
        revision.transition.predecessor.owner_revision, 1,
        "intent must bind the exact prior owner revision"
    );
    assert_eq!(
        revision
            .transition
            .successor
            .as_ref()
            .expect("successor")
            .owner_revision,
        2
    );
}

#[test]
fn suppression_policy_blocks_future_candidate_writes_and_reports_policy_id() {
    let control = InMemoryControlStore::default();
    let selector = MemoryGovernanceSelector {
        memory_space_id: Some("space-user".to_string()),
        subject_id: Some("agent:assistant-main".to_string()),
        kind: Some(LongTermMemoryKind::Preference),
        topic_pattern: Some("temporary-*".to_string()),
        source_chat_id: None,
        source_scope: None,
    };

    let report = apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::Suppress {
            selector: selector.clone(),
            duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
        },
        "user_said_do_not_remember_temporary_preferences".to_string(),
        false,
        NOW_SECS + 7,
    )
    .expect("policy report");

    assert!(report.accepted);
    assert!(report.policy_id.is_some());
    assert_eq!(report.affected_future_writes, "suppressed");

    let policies = control.list_long_term_governance_policies(10).unwrap();
    assert_eq!(policies.len(), 1);
    assert!(policies[0].matches_candidate(
        Some("space-user"),
        Some("agent:assistant-main"),
        &LongTermMemoryKind::Preference,
        "temporary-ui-choice",
        None,
        LongTermMemorySourceScope::User
    ));
    assert!(policies[0].matches_candidate(
        Some("space-user"),
        Some("agent:assistant-main"),
        &LongTermMemoryKind::Preference,
        "temporary_ui_choice",
        None,
        LongTermMemorySourceScope::User
    ));
}

#[test]
fn resume_and_remove_suppression_only_remove_matching_policy_kind() {
    let control = InMemoryControlStore::default();
    let selector = MemoryGovernanceSelector {
        memory_space_id: Some("space-user".to_string()),
        subject_id: Some("agent:assistant-main".to_string()),
        kind: Some(LongTermMemoryKind::Preference),
        topic_pattern: Some("temporary-*".to_string()),
        source_chat_id: None,
        source_scope: None,
    };

    apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::Pause {
            selector: selector.clone(),
            expires_at: None,
        },
        "pause_temporary_preference_memory".to_string(),
        false,
        NOW_SECS + 8,
    )
    .expect("pause policy");
    apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::Suppress {
            selector: selector.clone(),
            duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
        },
        "suppress_temporary_preference_memory".to_string(),
        false,
        NOW_SECS + 9,
    )
    .expect("suppression policy");

    let resume = apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::Resume {
            target: policy_ref(&control, "pause"),
        },
        "resume_paused_temporary_preference_memory".to_string(),
        false,
        NOW_SECS + 10,
    )
    .expect("resume policy");

    assert_eq!(resume.operation, "policy.resume");
    assert_eq!(resume.policy_decision.reason, "matched_policy_count=1");
    let policies = control.list_long_term_governance_policies(10).unwrap();
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0].kind, "suppress");

    let remove_suppression = apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::RemoveSuppression {
            target: policy_ref(&control, "suppress"),
        },
        "remove_suppression_temporary_preference_memory".to_string(),
        false,
        NOW_SECS + 11,
    )
    .expect("remove suppression policy");

    assert_eq!(remove_suppression.operation, "policy.remove_suppression");
    assert_eq!(
        remove_suppression.policy_decision.reason,
        "matched_policy_count=1"
    );
    assert!(control
        .list_long_term_governance_policies(10)
        .unwrap()
        .is_empty());
}

#[test]
fn control_pagination_visits_every_matching_record_once_with_default_query() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    let read_control = ReadOnlyControlView(&control);
    let mut expected = std::collections::BTreeSet::new();
    for index in 0..9 {
        expected.insert(store.seed(draft(
            LongTermMemoryKind::Preference,
            &format!("page-topic-{index}"),
            &format!("Page preference {index}"),
        )));
    }
    for query_limit in [0, 1, 96] {
        for page_size in [1, 2, 8, 9, 10] {
            let mut cursor = None;
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let page = list_long_term_memory_control_page(
                    &store,
                    &read_control,
                    LongTermMemoryControlListRequest {
                        query: LongTermMemoryQuery {
                            limit: query_limit,
                            ..Default::default()
                        },
                        cursor,
                        limit: page_size,
                        view: MemoryLongTermControlView::HostUi,
                    },
                )
                .unwrap();
                assert_eq!(
                    page.total_visible,
                    expected.len(),
                    "query limit must not truncate control pagination"
                );
                for row in page.records {
                    assert!(seen.insert(row.record.id), "duplicate record");
                }
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
                assert!(seen.len() < expected.len(), "cursor must terminate");
            }
            assert_eq!(seen, expected, "pagination skipped a matching owner");
        }
    }
}

#[test]
fn control_pagination_rejects_unknown_cursor_instead_of_restarting() {
    let store = InMemoryLongTermStore::default();
    let control = InMemoryControlStore::default();
    store.seed(draft(
        LongTermMemoryKind::Preference,
        "cursor-topic",
        "Cursor preference",
    ));
    let result = list_long_term_memory_control_page(
        &store,
        &ReadOnlyControlView(&control),
        LongTermMemoryControlListRequest {
            query: LongTermMemoryQuery::default(),
            cursor: Some("unknown-anchor".into()),
            limit: 1,
            view: MemoryLongTermControlView::HostUi,
        },
    );
    assert!(
        result.is_err(),
        "unknown cursor must not replay the first page"
    );
}

#[test]
fn policy_recreation_has_distinct_incarnation() {
    let control = InMemoryControlStore::default();
    let selector = MemoryGovernanceSelector {
        memory_space_id: Some("space-user".into()),
        subject_id: Some("agent:assistant-main".into()),
        kind: None,
        topic_pattern: Some("sensitive-*".into()),
        source_chat_id: None,
        source_scope: None,
    };
    let create = |time| {
        apply_long_term_memory_governance_policy_mutation(
            &control,
            MemoryGovernancePolicyMutation::Suppress {
                selector: selector.clone(),
                duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
            },
            "suppress".into(),
            false,
            time,
        )
        .unwrap()
    };
    let first = create(NOW_SECS);
    apply_long_term_memory_governance_policy_mutation(
        &control,
        MemoryGovernancePolicyMutation::RemoveSuppression {
            target: policy_ref(&control, "suppress"),
        },
        "resume".into(),
        false,
        NOW_SECS + 1,
    )
    .unwrap();
    let second = create(NOW_SECS + 2);
    assert_ne!(
        first.policy_id, second.policy_id,
        "new policy must not alias removed policy"
    );
}

#[test]
fn policy_revision_survives_clock_rollback_without_invalid_persistent_times() {
    for pause in [false, true] {
        let control = InMemoryControlStore::default();
        let selector = MemoryGovernanceSelector {
            memory_space_id: Some("space-user".into()),
            subject_id: Some("agent:assistant-main".into()),
            kind: None,
            topic_pattern: Some("clock-*".into()),
            source_chat_id: None,
            source_scope: None,
        };
        let operation = if pause {
            MemoryGovernancePolicyMutation::Pause {
                selector,
                expires_at: None,
            }
        } else {
            MemoryGovernancePolicyMutation::Suppress {
                selector,
                duration: MemoryGovernanceSuppressionDuration::UntilManualResume,
            }
        };
        apply_long_term_memory_governance_policy_mutation(
            &control,
            operation.clone(),
            "initial policy".into(),
            false,
            NOW_SECS,
        )
        .unwrap();
        let before = control
            .list_long_term_governance_policies(8)
            .unwrap()
            .pop()
            .unwrap();
        apply_long_term_memory_governance_policy_mutation(
            &control,
            operation,
            "updated policy".into(),
            false,
            NOW_SECS - 1,
        )
        .unwrap();
        let after = control
            .list_long_term_governance_policies(8)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(after.policy_id, before.policy_id);
        assert_eq!(after.policy_revision, before.policy_revision + 1);
        assert_eq!(after.created_at, before.created_at);
        assert_eq!(after.updated_at, before.updated_at);
        after.validate_contract().unwrap();
        let mut invalid = after;
        invalid.updated_at = invalid.created_at - 1;
        assert!(invalid.validate_contract().is_err());
    }
}

fn policy_ref(
    control: &InMemoryControlStore,
    kind: &str,
) -> bm_core::memory::MemoryGovernancePolicyRef {
    let policy = control
        .list_long_term_governance_policies(usize::MAX)
        .unwrap()
        .into_iter()
        .find(|policy| policy.kind == kind)
        .unwrap();
    bm_core::memory::MemoryGovernancePolicyRef {
        policy_id: policy.policy_id,
        policy_revision: policy.policy_revision,
    }
}
