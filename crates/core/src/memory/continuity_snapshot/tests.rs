use super::*;
use crate::memory::{
    CoreRevisionActionKind, CoreRevisionOutcome, CoreRevisionRecord, CoreRevisionRecordChange,
    ExecutionStatus, LongTermMemoryConfidence, LongTermMemoryFreshness, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, MemoryPrivacyClass, SessionMessage,
};
use std::sync::Mutex;

const TEST_SUBJECT_ID: &str = "agent:test";

fn sample_entry(kind: LongTermMemoryKind, topic: &str) -> LongTermMemoryEntry {
    LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: format!("{}:{}", kind.label(), topic),
        kind,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: topic.to_string(),
        content: format!("content for {}", topic),
        keywords: vec![topic.to_string()],
        source_chat_id: Some("chat-1".to_string()),
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::Chat,
        subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: crate::memory::LongTermMemoryProvenance {
            source_authority: crate::memory::MemoryEvidenceAuthority::UserAsserted,
            semantic_judgment_source: None,
        },
        confidence: LongTermMemoryConfidence::High,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: LongTermMemoryStaleHint::None,
        supporting_citations: vec!["transcript:chat-1#message=1".to_string()],
        canonical_entities: Vec::new(),
        evidence_count: 1,
        created_at: 1,
        updated_at: 2,
        observed_at: 2,
        last_confirmed_at: Some(2),
        source_revision: Some(1),
        owner_revision: 1,
        last_used_at: 0,
    }
}

#[derive(Default)]
struct StubLongTermMemoryStore {
    entries: Vec<LongTermMemoryEntry>,
    imported: Mutex<Vec<LongTermMemoryDraft>>,
    list_calls: Mutex<usize>,
}

impl LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], _now_secs: u64) -> Result<usize> {
        self.imported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(drafts);
        Ok(drafts.len())
    }

    fn recall(
        &self,
        _query: &str,
        _source_chat_id: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn get(&self, _id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(None)
    }

    fn list(&self, _limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        *self
            .list_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
        Ok(self.entries.clone())
    }

    fn delete(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn delete_slot(&self, _slot: &super::super::LongTermMemorySlot) -> Result<bool> {
        Ok(false)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.entries.len())
    }
}

#[derive(Default)]
struct StubSummaryStore {
    value: Mutex<Option<(String, usize)>>,
    read_calls: Mutex<usize>,
}

impl SessionSummaryStore for StubSummaryStore {
    fn get(&self, _chat_id: &str) -> Result<Option<String>> {
        *self
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
        Ok(self
            .value
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(summary, _)| summary.clone()))
    }

    fn set(&self, _chat_id: &str, summary: &str) -> Result<()> {
        self.set_with_count(_chat_id, summary, 0)
    }

    fn set_with_count(&self, _chat_id: &str, summary: &str, message_count: usize) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((summary.to_string(), message_count));
        Ok(())
    }

    fn get_with_count(&self, _chat_id: &str) -> Result<Option<(String, usize)>> {
        *self
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
}

#[derive(Default)]
struct StubExecutionStateStore {
    state: Mutex<Option<ExecutionState>>,
}

impl ExecutionStateStore for StubExecutionStateStore {
    fn get(&self, _chat_id: &str) -> Result<Option<ExecutionState>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, state: &ExecutionState) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfModelStore {
    state: Mutex<Option<SelfModel>>,
}

impl SelfModelStore for StubSelfModelStore {
    fn get(&self, _chat_id: &str) -> Result<Option<SelfModel>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, model: &SelfModel) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfAuthoredCoreStore {
    state: Mutex<Option<SelfAuthoredCore>>,
}

impl SelfAuthoredCoreStore for StubSelfAuthoredCoreStore {
    fn get(&self, _scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, core: &SelfAuthoredCore) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(core.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubCoreRevisionLedgerStore {
    state: Mutex<Option<CoreRevisionLedger>>,
}

impl CoreRevisionLedgerStore for StubCoreRevisionLedgerStore {
    fn get(&self, _scope_id: &str) -> Result<Option<CoreRevisionLedger>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, ledger: &CoreRevisionLedger) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(ledger.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfContinuityStore {
    state: Mutex<Option<SelfContinuity>>,
}

impl SelfContinuityStore for StubSelfContinuityStore {
    fn get(&self, _chat_id: &str) -> Result<Option<SelfContinuity>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, continuity: &SelfContinuity) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(continuity.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

struct StubSessionStore {
    chat_ids: Vec<String>,
}

impl SessionStore for StubSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        Ok(())
    }

    fn load_recent(&self, _chat_id: &str, _n: usize) -> Result<Vec<SessionMessage>> {
        Ok(Vec::new())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(self.chat_ids.clone())
    }
}

struct MultiSelfContinuityStore {
    entries: std::collections::HashMap<String, SelfContinuity>,
}

impl SelfContinuityStore for MultiSelfContinuityStore {
    fn get(&self, chat_id: &str) -> Result<Option<SelfContinuity>> {
        Ok(self.entries.get(chat_id).cloned())
    }

    fn set(&self, _chat_id: &str, _continuity: &SelfContinuity) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubRelationshipConstitutionStore {
    value: Mutex<Option<RelationshipConstitution>>,
}

impl RelationshipConstitutionStore for StubRelationshipConstitutionStore {
    fn get(&self, _scope_id: &str) -> Result<Option<RelationshipConstitution>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, constitution: &RelationshipConstitution) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(constitution.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubRelationshipPortfolioStore {
    value: Option<RelationshipPortfolio>,
}

impl RelationshipPortfolioStore for StubRelationshipPortfolioStore {
    fn get(&self, _scope_id: &str) -> Result<Option<RelationshipPortfolio>> {
        Ok(self.value.clone())
    }

    fn set(&self, _scope_id: &str, _portfolio: &RelationshipPortfolio) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Ok(())
    }
}

struct StubRelationshipTopologyStore {
    entries: std::collections::HashMap<String, RelationshipTopology>,
}

impl RelationshipTopologyStore for StubRelationshipTopologyStore {
    fn get(&self, scope_id: &str) -> Result<Option<RelationshipTopology>> {
        Ok(self.entries.get(scope_id).cloned())
    }

    fn set(&self, _scope_id: &str, _topology: &RelationshipTopology) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Ok(())
    }
}

#[test]
fn bootstrap_snapshot_filters_to_core_fact_kinds() {
    let store = StubLongTermMemoryStore {
        entries: vec![
            sample_entry(LongTermMemoryKind::Profile, "owner_profile"),
            sample_entry(LongTermMemoryKind::Relationship, "owner_relation"),
            sample_entry(LongTermMemoryKind::Task, "task"),
        ],
        ..Default::default()
    };
    let summary = StubSummaryStore::default();
    *summary.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(("summary".to_string(), 3));
    let snapshot = export_continuity_snapshot(
        ContinuitySnapshotExportContext {
            long_term_memory_store: &store,
            session_summary_store: &summary,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
            relationship_topology_store: &StubRelationshipTopologyStore {
                entries: std::collections::HashMap::new(),
            },
        },
        "test-memory-space",
        TEST_SUBJECT_ID,
        "chat-1",
        ContinuitySnapshotMode::Bootstrap,
        10,
    )
    .unwrap();
    assert_eq!(snapshot.long_term_memory.len(), 2);
    assert_eq!(snapshot.summary_message_count, Some(3));
    assert!(snapshot
        .long_term_memory
        .iter()
        .all(|entry| entry.kind != LongTermMemoryKind::Task));
}

#[test]
fn import_planning_rejects_cross_subject_snapshot_before_store_reads() {
    let long_term_store = StubLongTermMemoryStore {
        entries: vec![sample_entry(LongTermMemoryKind::Fact, "cross_subject")],
        ..StubLongTermMemoryStore::default()
    };
    let summary_store = StubSummaryStore::default();
    let snapshot = ContinuitySnapshot {
        version: CONTINUITY_SNAPSHOT_VERSION,
        exported_at: 20,
        mode: ContinuitySnapshotMode::FullRestore,
        memory_space_id: "space-a".to_string(),
        chat_id: "chat-old".to_string(),
        subject_id: "subject-other".to_string(),
        manifest: ContinuitySnapshotManifest::default(),
        summary_text: Some("must not be read".to_string()),
        summary_message_count: Some(1),
        long_term_memory: vec![sample_entry(LongTermMemoryKind::Fact, "cross_subject")],
        self_model: None,
        self_authored_core: None,
        core_revision_ledger: None,
        self_continuity: None,
        relationship_portfolio: None,
        relationship_constitution: None,
        execution_state: None,
    };
    let error = plan_continuity_snapshot_import(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        },
        "chat-old",
        &snapshot,
        ContinuitySnapshotImportMode::FullRestore,
        SharedFactWriteGovernanceContext::new(
            "space-a",
            "subject-mounted",
            "subject-mounted",
            SharedMemoryWriteSource::SnapshotImport,
        ),
    )
    .expect_err("cross-subject recovery snapshot must fail closed");

    assert_eq!(error.stage(), "continuity_snapshot_scope_binding");
    assert_eq!(
        *long_term_store
            .list_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
    assert_eq!(
        *summary_store
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
}

#[test]
fn import_planning_rejects_cross_memory_space_before_store_reads() {
    let long_term_store = StubLongTermMemoryStore::default();
    let summary_store = StubSummaryStore::default();
    let snapshot = ContinuitySnapshot {
        version: CONTINUITY_SNAPSHOT_VERSION,
        exported_at: 20,
        mode: ContinuitySnapshotMode::FullRestore,
        memory_space_id: "space-origin".to_string(),
        chat_id: "chat-a".to_string(),
        subject_id: "subject-mounted".to_string(),
        manifest: ContinuitySnapshotManifest::default(),
        summary_text: Some("must remain in the source space".to_string()),
        summary_message_count: Some(1),
        long_term_memory: Vec::new(),
        self_model: None,
        self_authored_core: None,
        core_revision_ledger: None,
        self_continuity: None,
        relationship_portfolio: None,
        relationship_constitution: None,
        execution_state: None,
    };

    let error = plan_continuity_snapshot_import(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        },
        "chat-a",
        &snapshot,
        ContinuitySnapshotImportMode::FullRestore,
        SharedFactWriteGovernanceContext::new(
            "space-target",
            "subject-mounted",
            "subject-mounted",
            SharedMemoryWriteSource::SnapshotImport,
        ),
    )
    .expect_err("restore must not import a snapshot into another memory space");

    assert_eq!(error.stage(), "continuity_snapshot_scope_binding");
    assert_eq!(
        *long_term_store
            .list_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
    assert_eq!(
        *summary_store
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
}

#[test]
fn import_planning_rejects_cross_chat_scope_before_store_reads() {
    let long_term_store = StubLongTermMemoryStore::default();
    let summary_store = StubSummaryStore::default();
    let snapshot = ContinuitySnapshot {
        version: CONTINUITY_SNAPSHOT_VERSION,
        exported_at: 20,
        mode: ContinuitySnapshotMode::FullRestore,
        memory_space_id: "space-a".to_string(),
        chat_id: "chat-original".to_string(),
        subject_id: "subject-mounted".to_string(),
        manifest: ContinuitySnapshotManifest::default(),
        summary_text: Some("must not be remapped".to_string()),
        summary_message_count: Some(1),
        long_term_memory: Vec::new(),
        self_model: None,
        self_authored_core: None,
        core_revision_ledger: None,
        self_continuity: None,
        relationship_portfolio: None,
        relationship_constitution: None,
        execution_state: None,
    };

    let error = plan_continuity_snapshot_import(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        },
        "chat-target",
        &snapshot,
        ContinuitySnapshotImportMode::FullRestore,
        SharedFactWriteGovernanceContext::new(
            "space-a",
            "subject-mounted",
            "subject-mounted",
            SharedMemoryWriteSource::SnapshotImport,
        ),
    )
    .expect_err("restore must not remap a snapshot onto another chat scope");

    assert_eq!(error.stage(), "continuity_snapshot_scope_binding");
    assert_eq!(
        *long_term_store
            .list_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
    assert_eq!(
        *summary_store
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
}

#[test]
fn recovery_export_rejects_noncanonical_subject_before_store_reads() {
    let long_term_store = StubLongTermMemoryStore::default();
    let summary_store = StubSummaryStore::default();
    let error = export_continuity_snapshot(
        ContinuitySnapshotExportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
            relationship_topology_store: &StubRelationshipTopologyStore {
                entries: std::collections::HashMap::new(),
            },
        },
        "test-memory-space",
        " subject-mounted ",
        "chat-a",
        ContinuitySnapshotMode::FullRestore,
        20,
    )
    .expect_err("noncanonical recovery subject must fail closed");

    assert_eq!(error.stage(), "continuity_snapshot_subject_binding");
    assert_eq!(
        *long_term_store
            .list_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
    assert_eq!(
        *summary_store
            .read_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        0
    );
}

#[test]
fn full_restore_import_restores_execution_state() {
    let store = StubLongTermMemoryStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore::default();
    let core_revision_ledger_store = StubCoreRevisionLedgerStore::default();
    let self_continuity_store = StubSelfContinuityStore::default();
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_scope_id =
        crate::memory::relationship_scope_id(TEST_SUBJECT_ID, "chat_channel", "chat-1");
    let snapshot = ContinuitySnapshot {
        version: CONTINUITY_SNAPSHOT_VERSION,
        exported_at: 11,
        mode: ContinuitySnapshotMode::FullRestore,
        memory_space_id: "test-memory-space".to_string(),
        chat_id: "chat-1".to_string(),
        subject_id: TEST_SUBJECT_ID.to_string(),
        manifest: ContinuitySnapshotManifest {
            relationship_scope_id: Some(relationship_scope_id.clone()),
            ..ContinuitySnapshotManifest::default()
        },
        summary_text: None,
        summary_message_count: None,
        long_term_memory: vec![sample_entry(LongTermMemoryKind::Profile, "owner_profile")],
        self_model: Some(SelfModel {
            continuity_anchor: "same line".to_string(),
            self_narrative: String::new(),
            relationship_state: String::new(),
            private_notes: String::new(),
            updated_at: 11,
            ..SelfModel::default()
        }),
        self_authored_core: Some(SelfAuthoredCore {
            revision: 1,
            stability_score: 64,
            last_reviewed_at: 11,
            identity_anchor: "board self".to_string(),
            priority_constitution: vec![
                "self_authored_core".to_string(),
                "boundary".to_string(),
                "user_contract".to_string(),
            ],
            change_protocol: "revise only after stable evidence".to_string(),
            updated_at: 11,
            ..SelfAuthoredCore::default()
        }),
        core_revision_ledger: Some(CoreRevisionLedger {
            entries: vec![CoreRevisionRecord {
                based_on_revision: 0,
                resulting_revision: 1,
                relationship_scope_id: relationship_scope_id.clone(),
                source_layers: vec!["self_model".to_string()],
                outcome: CoreRevisionOutcome::Adopted,
                evidence_summary: vec!["bootstrap".to_string()],
                counterevidence: Vec::new(),
                accepted_changes: vec![CoreRevisionRecordChange {
                    kind: CoreRevisionActionKind::ReviseIdentityAnchor,
                    summary: "bootstrap".to_string(),
                }],
                rejected_changes: Vec::new(),
                conflict_classes: Vec::new(),
                corrects_revision: None,
                correction_kind: None,
                observation_due_at: 11,
                adjudication_reason: "bootstrap".to_string(),
                rationale: "seed".to_string(),
                stability_score: 64,
                reviewed_at: 11,
            }],
            updated_at: 11,
        }),
        self_continuity: Some(SelfContinuity {
            wake_anchor: "same wake".to_string(),
            current_self_state: String::new(),
            recent_changes: String::new(),
            continuity_bridge: String::new(),
            priority_posture: String::new(),
            relationship_posture: String::new(),
            task_posture: String::new(),
            last_user_turn_at: 11,
            last_user_chat_id: "chat-1".to_string(),
            last_user_channel: "chat_channel".to_string(),
            last_autonomy_run_at: 0,
            updated_at: 11,
        }),
        relationship_constitution: Some(RelationshipConstitution {
            scope_id: relationship_scope_id.clone(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            board_revision: 1,
            governance_state: crate::memory::RelationshipGovernanceState::Maintain,
            inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
            task_scope_ceiling: crate::memory::RelationshipTaskScopeCeiling::Brief,
            updated_at: 11,
            ..RelationshipConstitution::default()
        }),
        relationship_portfolio: Some(RelationshipPortfolio {
            entries: vec![crate::memory::RelationshipPortfolioEntry {
                scope_id: relationship_scope_id,
                channel: "chat_channel".to_string(),
                chat_id: "chat-1".to_string(),
                governance_state: crate::memory::RelationshipGovernanceState::Maintain,
                inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
                priority_score: 220,
                reason: "maintain".to_string(),
                source_updated_at: 11,
                last_active_at: 11,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 11,
        }),
        execution_state: Some(ExecutionState {
            status: ExecutionStatus::Active,
            goal: "finish migration".to_string(),
            progress: String::new(),
            blocker: String::new(),
            next_action: "boot on new device".to_string(),
            last_output: String::new(),
            updated_at: 11,
            ..ExecutionState::default()
        }),
    };
    let outcome = import_continuity_snapshot(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &store,
            session_summary_store: &StubSummaryStore::default(),
            execution_state_store: &execution_state_store,
            self_model_store: &self_model_store,
            self_authored_core_store: &self_authored_core_store,
            core_revision_ledger_store: &core_revision_ledger_store,
            self_continuity_store: &self_continuity_store,
            relationship_constitution_store: &relationship_constitution_store,
            relationship_portfolio_store: &relationship_portfolio_store,
        },
        &store,
        "chat-1",
        &snapshot,
        ContinuitySnapshotImportMode::FullRestore,
    )
    .unwrap();
    assert_eq!(outcome.long_term_imported, 1);
    assert!(outcome.self_model_restored);
    assert!(outcome.self_authored_core_restored);
    assert!(outcome.core_revision_ledger_restored);
    assert!(outcome.self_continuity_restored);
    assert!(outcome.relationship_constitution_restored);
    assert!(outcome.relationship_portfolio_restored);
    assert!(outcome.execution_state_restored);
    assert_eq!(
        outcome.long_term_write_outcome.source,
        SharedMemoryWriteSource::SnapshotImport
    );
}

#[test]
fn full_restore_import_restores_summary_text() {
    let summary_store = StubSummaryStore::default();
    let long_term_store = StubLongTermMemoryStore::default();
    let outcome = import_continuity_snapshot(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        },
        &long_term_store,
        "chat-new",
        &ContinuitySnapshot {
            version: CONTINUITY_SNAPSHOT_VERSION,
            exported_at: 20,
            mode: ContinuitySnapshotMode::Bootstrap,
            memory_space_id: "test-memory-space".to_string(),
            chat_id: "chat-new".to_string(),
            subject_id: TEST_SUBJECT_ID.to_string(),
            manifest: ContinuitySnapshotManifest::default(),
            summary_text: Some("stable summary".to_string()),
            summary_message_count: Some(12),
            long_term_memory: Vec::new(),
            self_model: None,
            self_authored_core: None,
            core_revision_ledger: None,
            self_continuity: None,
            relationship_constitution: None,
            relationship_portfolio: None,
            execution_state: None,
        },
        ContinuitySnapshotImportMode::BootstrapImport,
    )
    .unwrap();
    assert!(outcome.summary_restored);
    assert_eq!(
        summary_store.get_with_count("chat-new").unwrap(),
        Some(("stable summary".to_string(), 12))
    );
}

#[test]
fn full_restore_import_does_not_override_newer_local_summary() {
    let summary_store = StubSummaryStore::default();
    let long_term_store = StubLongTermMemoryStore::default();
    summary_store
        .set_with_count("chat-new", "newer local summary", 18)
        .unwrap();
    let outcome = import_continuity_snapshot(
        ContinuitySnapshotImportContext {
            long_term_memory_store: &long_term_store,
            session_summary_store: &summary_store,
            execution_state_store: &StubExecutionStateStore::default(),
            self_model_store: &StubSelfModelStore::default(),
            self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
            core_revision_ledger_store: &StubCoreRevisionLedgerStore::default(),
            self_continuity_store: &StubSelfContinuityStore::default(),
            relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
            relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        },
        &long_term_store,
        "chat-new",
        &ContinuitySnapshot {
            version: CONTINUITY_SNAPSHOT_VERSION,
            exported_at: 20,
            mode: ContinuitySnapshotMode::Bootstrap,
            memory_space_id: "test-memory-space".to_string(),
            chat_id: "chat-new".to_string(),
            subject_id: TEST_SUBJECT_ID.to_string(),
            manifest: ContinuitySnapshotManifest::default(),
            summary_text: Some("older snapshot summary".to_string()),
            summary_message_count: Some(11),
            long_term_memory: Vec::new(),
            self_model: None,
            self_authored_core: None,
            core_revision_ledger: None,
            self_continuity: None,
            relationship_constitution: None,
            relationship_portfolio: None,
            execution_state: None,
        },
        ContinuitySnapshotImportMode::BootstrapImport,
    )
    .unwrap();
    assert!(!outcome.summary_restored);
    assert_eq!(
        summary_store.get_with_count("chat-new").unwrap(),
        Some(("newer local summary".to_string(), 18))
    );
}

#[test]
fn select_active_chat_ids_prefers_preferred_and_requested_subject_anchor() {
    let session_store = StubSessionStore {
        chat_ids: vec![
            "chat-stale".to_string(),
            "chat-recent".to_string(),
            "chat-preferred".to_string(),
        ],
    };
    let continuity_store = MultiSelfContinuityStore {
        entries: [(
            TEST_SUBJECT_ID.to_string(),
            SelfContinuity {
                wake_anchor: String::new(),
                current_self_state: String::new(),
                recent_changes: String::new(),
                continuity_bridge: String::new(),
                priority_posture: String::new(),
                relationship_posture: String::new(),
                task_posture: String::new(),
                last_user_turn_at: 990,
                last_user_chat_id: "chat-recent".to_string(),
                last_user_channel: "chat_channel".to_string(),
                last_autonomy_run_at: 995,
                updated_at: 995,
            },
        )]
        .into_iter()
        .collect(),
    };
    let topology_store = StubRelationshipTopologyStore {
        entries: [(
            TEST_SUBJECT_ID.to_string(),
            RelationshipTopology {
                entries: vec![crate::memory::RelationshipTopologyEntry {
                    scope_id: "rel:chat_channel:chat-recent".to_string(),
                    channel: "chat_channel".to_string(),
                    chat_id: "chat-recent".to_string(),
                    last_user_turn_at: 995,
                    last_persona_turn_at: 995,
                    ..crate::memory::RelationshipTopologyEntry::default()
                }],
                updated_at: 995,
            },
        )]
        .into_iter()
        .collect(),
    };
    let portfolio_store = StubRelationshipPortfolioStore {
        value: Some(RelationshipPortfolio {
            entries: vec![crate::memory::RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:chat-recent".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "chat-recent".to_string(),
                governance_state: crate::memory::RelationshipGovernanceState::Maintain,
                inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
                priority_score: 240,
                reason: "maintain".to_string(),
                source_updated_at: 995,
                last_active_at: 995,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 995,
        }),
    };
    let selected = select_active_continuity_snapshot_chat_ids(
        TEST_SUBJECT_ID,
        &session_store,
        &continuity_store,
        &portfolio_store,
        &topology_store,
        Some("chat-preferred"),
        1_000,
        120,
        4,
    );
    assert_eq!(
        selected,
        vec!["chat-preferred".to_string(), "chat-recent".to_string()]
    );
}

#[test]
fn select_active_chat_ids_is_bound_to_requested_subject_in_both_directions() {
    let board_subject_id = TEST_SUBJECT_ID;
    let current_subject_id = "subject:current";
    let session_store = StubSessionStore {
        chat_ids: vec!["chat-board".to_string(), "chat-current".to_string()],
    };
    let continuity_store = MultiSelfContinuityStore {
        entries: [
            (
                board_subject_id.to_string(),
                SelfContinuity {
                    last_user_turn_at: 990,
                    last_user_chat_id: "chat-board".to_string(),
                    updated_at: 995,
                    ..SelfContinuity::default()
                },
            ),
            (
                current_subject_id.to_string(),
                SelfContinuity {
                    last_user_turn_at: 980,
                    last_user_chat_id: "chat-current".to_string(),
                    updated_at: 985,
                    ..SelfContinuity::default()
                },
            ),
        ]
        .into_iter()
        .collect(),
    };
    let portfolio_store = StubRelationshipPortfolioStore::default();
    let topology_store = StubRelationshipTopologyStore {
        entries: std::collections::HashMap::new(),
    };

    let select = |subject_id| {
        select_active_continuity_snapshot_chat_ids(
            subject_id,
            &session_store,
            &continuity_store,
            &portfolio_store,
            &topology_store,
            None,
            1_000,
            120,
            4,
        )
    };

    assert_eq!(select(board_subject_id), vec!["chat-board".to_string()]);
    assert_eq!(select(current_subject_id), vec!["chat-current".to_string()]);
}

#[test]
fn select_personality_governance_targets_falls_back_to_anchor_when_rankers_skip_relation() {
    let continuity = SelfContinuity {
        last_user_chat_id: "chat-a".to_string(),
        last_user_channel: "qq".to_string(),
        updated_at: 950,
        ..SelfContinuity::default()
    };
    let portfolio = RelationshipPortfolio {
        entries: vec![crate::memory::RelationshipPortfolioEntry {
            scope_id: "rel:tg:chat-a".to_string(),
            channel: "tg".to_string(),
            chat_id: "chat-a".to_string(),
            governance_state: crate::memory::RelationshipGovernanceState::Maintain,
            inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
            priority_score: 180,
            reason: "stable_anchor".to_string(),
            source_updated_at: 900,
            last_active_at: 900,
            needs_runtime_attention: false,
            last_selected_at: 900,
            next_review_at: 10_000,
        }],
        updated_at: 900,
    };

    let selected =
        select_personality_governance_targets(Some(&continuity), Some(&portfolio), None, 1_000, 1);

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].scope_id, "rel:tg:chat-a");
    assert_eq!(selected[0].reason, "continuity_anchor");
}

#[test]
fn select_personality_governance_targets_prefers_ranked_exact_relation_before_anchor() {
    let continuity = SelfContinuity {
        last_user_chat_id: "chat-a".to_string(),
        last_user_channel: "qq".to_string(),
        updated_at: 950,
        ..SelfContinuity::default()
    };
    let portfolio = RelationshipPortfolio {
        entries: vec![crate::memory::RelationshipPortfolioEntry {
            scope_id: "rel:qq:chat-a".to_string(),
            channel: "qq".to_string(),
            chat_id: "chat-a".to_string(),
            governance_state: crate::memory::RelationshipGovernanceState::Repair,
            inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
            priority_score: 240,
            reason: "repair_due".to_string(),
            source_updated_at: 980,
            last_active_at: 980,
            needs_runtime_attention: true,
            last_selected_at: 0,
            next_review_at: 0,
        }],
        updated_at: 980,
    };

    let selected =
        select_personality_governance_targets(Some(&continuity), Some(&portfolio), None, 1_000, 1);

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].scope_id, "rel:qq:chat-a");
    assert!(selected[0].reason.contains("preferred_relation"));
}

#[test]
fn select_personality_governance_targets_deduplicates_portfolio_and_topology_hits() {
    let continuity = SelfContinuity {
        last_user_chat_id: "chat-a".to_string(),
        last_user_channel: "qq".to_string(),
        updated_at: 980,
        ..SelfContinuity::default()
    };
    let portfolio = RelationshipPortfolio {
        entries: vec![crate::memory::RelationshipPortfolioEntry {
            scope_id: "rel:qq:chat-a".to_string(),
            channel: "qq".to_string(),
            chat_id: "chat-a".to_string(),
            governance_state: crate::memory::RelationshipGovernanceState::Repair,
            inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
            priority_score: 220,
            reason: "repair".to_string(),
            source_updated_at: 980,
            last_active_at: 980,
            needs_runtime_attention: true,
            last_selected_at: 0,
            next_review_at: 0,
        }],
        updated_at: 980,
    };
    let topology = RelationshipTopology {
        entries: vec![crate::memory::RelationshipTopologyEntry {
            scope_id: "rel:qq:chat-a".to_string(),
            channel: "qq".to_string(),
            chat_id: "chat-a".to_string(),
            last_active_at: 980,
            last_user_turn_at: 980,
            last_runtime_refresh_at: 900,
            ..crate::memory::RelationshipTopologyEntry::default()
        }],
        updated_at: 980,
    };

    let selected = select_personality_governance_targets(
        Some(&continuity),
        Some(&portfolio),
        Some(&topology),
        1_000,
        3,
    );

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].scope_id, "rel:qq:chat-a");
    assert!(selected[0].reason.contains("repair"));
}
