use super::*;

use crate::agent::{ActiveWorkRecord, ActiveWorkStore};

use crate::error::{Error, Result};

use crate::memory::{
    AutonomyStrategy, AutonomyStrategyStore, ExecutionState, ExecutionStateStore, ExecutionStatus,
    FeltSignificance, FeltSignificanceStore, InnerConflict, InnerConflictStore, InnerLife,
    InnerLifeStore, LongTermMemoryEntry, LongTermMemoryKind, LongTermMemorySlot,
    LongTermMemoryStore, MemoryPrivacyClass, MemoryStore, MentalPrivacyState, MentalPrivacyStore,
    OuterVoice, OuterVoiceStore, PrivateDocEntry, PrivateDocStore, PrivateDocWorkspace,
    PrivateGardenDoc, PrivateGardenDocRecord, PrivateGardenStore, PromptParticipationPlan,
    PromptRecallIntent, RelationshipConstitution, RelationshipConstitutionStore,
    RelationshipTopology, RelationshipTopologyStore, SelfAuthoredCore, SelfAuthoredCoreStore,
    SelfContinuity, SelfContinuityStore, SelfModel, SelfModelStore, SessionMessage, SessionStore,
    SessionSummaryStore, TemperamentContinuity, TemperamentContinuityStore, TurnBlockerLedger,
    TurnContinuityEvidence, TurnContinuityEvidenceStore, TurnDeliberationClass, TurnExecutionClass,
    TurnLedger, TurnLedgerStatus, TurnLedgerStore, TurnModeSnapshotLedger, TurnObservationLedger,
    TurnPersonaPressureLevel, TurnToolPathLedger, WorldSense, WorldSenseStore,
};

use crate::platform::SkillStorage;

use crate::task::{TaskItem, TaskQuery, TaskStore};

use std::collections::{BTreeMap, HashMap};

use std::sync::atomic::{AtomicU32, Ordering};

use std::sync::Mutex;

const TEST_SUBJECT_ID: &str = "agent:test";

#[derive(Default)]
struct StubSessionStore {
    recent: Mutex<Vec<SessionMessage>>,
}

impl SessionStore for StubSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        Ok(())
    }

    fn load_recent(&self, _chat_id: &str, limit: usize) -> Result<Vec<SessionMessage>> {
        let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let start = recent.len().saturating_sub(limit);
        Ok(recent[start..].to_vec())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

struct ErrorSessionStore;

impl SessionStore for ErrorSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        Ok(())
    }

    fn load_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<SessionMessage>> {
        Err(Error::config(
            "prompt_session_recent_messages",
            "session store unavailable",
        ))
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

fn semantic_projection(
    context: &PromptMemoryContext,
    private: bool,
    budget: usize,
) -> InhabitedSubjectProjection {
    compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
        context,
        mounted_subject_id: "agent:test",
        now_secs: 42,
        platform: "synthetic",
        device_identity: "agent:test",
        channel: "sdk.direct",
        chat_id: "synthetic-chat",
        pressure: PressureLevel::Normal,
        render_budget_chars: budget,
        runtime_private_context_allowed: private,
        foreground_disclosure_allowed: false,
        user_query: "continue the task",
        perception_capabilities: &[],
    })
}

fn minimal_prompt_context_for_projection() -> PromptMemoryContext {
    PromptMemoryContext {
        memory_health_issues: Vec::new(),
        personality_governance_gate_text: None,
        summary_text: None,
        message_summary_text: None,
        long_term_memory_text: None,
        continuity_capsule_text: None,
        archive_evidence_text: None,
        runtime_skill_text: None,
        recent_turn_observation_text: None,
        work_continuity_text: None,
        execution_state_text: None,
        task_workspace_text: None,
        task_recall_text: None,
        task_recall_bindings: Vec::new(),
        shared_factual_recall_report: crate::memory::RecallSelectionReport::default(),
        continuity_capsule_report: crate::memory::RecallSelectionReport::default(),
        archive_recall_report: crate::memory::RecallSelectionReport::default(),
        runtime_skill_recall_report: crate::memory::RecallSelectionReport::default(),
        task_recall_report: None,
        world_snapshot_text: None,
        world_sense_text: None,
        self_state_text: None,
        self_authored_core: None,
        self_authored_core_text: None,
        relationship_portfolio_text: None,
        relationship_constitution: None,
        relationship_constitution_text: None,
        persona_priority_text: None,
        self_continuity: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        autonomy_strategy: None,
        outer_voice: None,
        self_model_text: None,
        autonomy_strategy_text: None,
        outer_voice_text: None,
        inner_life_text: None,
        self_continuity_text: None,
        subject_working_continuity_text: None,
        private_workspace_text: None,
        private_garden_text: None,
        mental_privacy_adjudication_text: None,
        mental_privacy_text: None,
        recent_messages: Vec::new(),
        recent_message_lineage: Vec::new(),
        long_term_visual_lineage: Vec::new(),
        recall_router: PromptRecallRouterDecision {
            intent: PromptRecallIntent::Factual,
        },
    }
}

#[derive(Default)]
struct StubSessionSummaryStore {
    summary: Mutex<Option<(String, usize)>>,
}

impl SessionSummaryStore for StubSessionSummaryStore {
    fn get(&self, _chat_id: &str) -> Result<Option<String>> {
        Ok(self
            .summary
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(summary, _)| summary.clone()))
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        Ok(())
    }

    fn get_with_count(&self, _chat_id: &str) -> Result<Option<(String, usize)>> {
        Ok(self
            .summary
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }
}

#[derive(Default)]
struct ErrorSessionSummaryStore;

impl SessionSummaryStore for ErrorSessionSummaryStore {
    fn get(&self, _chat_id: &str) -> Result<Option<String>> {
        Err(Error::config(
            "prompt_session_summary",
            "summary store unavailable",
        ))
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        Ok(())
    }

    fn get_with_count(&self, _chat_id: &str) -> Result<Option<(String, usize)>> {
        Err(Error::config(
            "prompt_session_summary",
            "summary store unavailable",
        ))
    }
}

#[derive(Default)]
struct StubLongTermMemoryStore {
    entries: Mutex<Vec<LongTermMemoryEntry>>,
    last_query: Mutex<Option<String>>,
}

#[derive(Default)]
struct StubMemoryStore {
    daily_notes: Mutex<Vec<(String, String)>>,
}

impl MemoryStore for StubMemoryStore {
    fn get_memory(&self) -> Result<String> {
        Ok(String::new())
    }

    fn set_memory(&self, _content: &str) -> Result<()> {
        Ok(())
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        Ok(self
            .daily_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .take(recent_n)
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .daily_notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, content)| content.clone())
            .unwrap_or_default())
    }

    fn write_daily_note(&self, _name: &str, _content: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubTurnLedgerStore {
    ledger: Mutex<Option<TurnLedger>>,
}

#[derive(Default)]
struct CountingTurnLedgerStore {
    ledger: Mutex<Option<TurnLedger>>,
    list_recent_calls: AtomicU32,
}

struct ErrorTurnLedgerStore;

struct ErrorTurnContinuityEvidenceStore;

impl CountingTurnLedgerStore {
    fn list_recent_calls(&self) -> u32 {
        self.list_recent_calls.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
struct StubTurnContinuityEvidenceStore;

impl TurnContinuityEvidenceStore for StubTurnContinuityEvidenceStore {
    fn append(&self, _chat_id: &str, _evidence: &TurnContinuityEvidence) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnContinuityEvidence>> {
        Ok(Vec::new())
    }
}

impl TurnContinuityEvidenceStore for ErrorTurnContinuityEvidenceStore {
    fn append(&self, _chat_id: &str, _evidence: &TurnContinuityEvidence) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnContinuityEvidence>> {
        Err(crate::error::Error::config(
            "recent_persona_evidence_read",
            "evidence unreadable",
        ))
    }
}

#[derive(Default)]
struct StubSkillStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl SkillStorage for StubSkillStorage {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        Ok(())
    }
}

impl TurnLedgerStore for StubTurnLedgerStore {
    fn get(&self, _chat_id: &str) -> Result<Option<TurnLedger>> {
        Ok(self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn set(&self, _chat_id: &str, ledger: &TurnLedger) -> Result<()> {
        *self.ledger.lock().unwrap_or_else(|e| e.into_inner()) = Some(ledger.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.ledger.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

impl TurnLedgerStore for CountingTurnLedgerStore {
    fn get(&self, _chat_id: &str) -> Result<Option<TurnLedger>> {
        Ok(self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn set(&self, _chat_id: &str, ledger: &TurnLedger) -> Result<()> {
        *self.ledger.lock().unwrap_or_else(|e| e.into_inner()) = Some(ledger.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.ledger.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnLedger>> {
        self.list_recent_calls.fetch_add(1, Ordering::Relaxed);
        Ok(Vec::new())
    }
}

impl TurnLedgerStore for ErrorTurnLedgerStore {
    fn get(&self, _chat_id: &str) -> Result<Option<TurnLedger>> {
        Err(crate::error::Error::config(
            "turn_ledger_read",
            "ledger unreadable",
        ))
    }

    fn set(&self, _chat_id: &str, _ledger: &TurnLedger) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnLedger>> {
        Err(crate::error::Error::config(
            "turn_ledger_history_read",
            "history unreadable",
        ))
    }

    fn recent_persona_evidence(
        &self,
        _chat_id: &str,
    ) -> Result<Option<crate::memory::RecentPersonaEvidence>> {
        Err(crate::error::Error::config(
            "recent_persona_evidence_read",
            "evidence unreadable",
        ))
    }
}

#[derive(Default)]
struct StubWorldSenseStore {
    value: Mutex<Option<WorldSense>>,
}

#[derive(Default)]
struct StubMentalPrivacyStore {
    value: Mutex<Option<MentalPrivacyState>>,
}

impl MentalPrivacyStore for StubMentalPrivacyStore {
    fn get(&self, _chat_id: &str) -> Result<Option<MentalPrivacyState>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, state: &MentalPrivacyState) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingMentalPrivacyStore {
    value: Mutex<Option<MentalPrivacyState>>,
    get_calls: AtomicU32,
}

impl CountingMentalPrivacyStore {
    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl MentalPrivacyStore for CountingMentalPrivacyStore {
    fn get(&self, _chat_id: &str) -> Result<Option<MentalPrivacyState>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, state: &MentalPrivacyState) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

impl WorldSenseStore for StubWorldSenseStore {
    fn get(&self, _chat_id: &str) -> Result<Option<WorldSense>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, world_sense: &WorldSense) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(world_sense.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubAutonomyStrategyStore {
    value: Mutex<Option<AutonomyStrategy>>,
}

impl AutonomyStrategyStore for StubAutonomyStrategyStore {
    fn get(&self, _chat_id: &str) -> Result<Option<AutonomyStrategy>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, strategy: &AutonomyStrategy) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(strategy.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubOuterVoiceStore {
    value: Mutex<Option<OuterVoice>>,
}

impl OuterVoiceStore for StubOuterVoiceStore {
    fn get(&self, _chat_id: &str) -> Result<Option<OuterVoice>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, outer_voice: &OuterVoice) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(outer_voice.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingOuterVoiceStore {
    value: Mutex<Option<OuterVoice>>,
    get_calls: AtomicU32,
}

impl CountingOuterVoiceStore {
    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl OuterVoiceStore for CountingOuterVoiceStore {
    fn get(&self, _chat_id: &str) -> Result<Option<OuterVoice>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, outer_voice: &OuterVoice) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(outer_voice.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubInnerLifeStore {
    value: Mutex<Option<InnerLife>>,
}

impl InnerLifeStore for StubInnerLifeStore {
    fn get(&self, _chat_id: &str) -> Result<Option<InnerLife>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, inner_life: &InnerLife) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(inner_life.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfContinuityStore {
    value: Mutex<Option<SelfContinuity>>,
}

impl SelfContinuityStore for StubSelfContinuityStore {
    fn get(&self, _chat_id: &str) -> Result<Option<SelfContinuity>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, continuity: &SelfContinuity) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(continuity.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubFeltSignificanceStore {
    value: Mutex<Option<FeltSignificance>>,
}

impl FeltSignificanceStore for StubFeltSignificanceStore {
    fn get(&self, _scope_id: &str) -> Result<Option<FeltSignificance>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, significance: &FeltSignificance) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(significance.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubTemperamentContinuityStore {
    value: Mutex<Option<TemperamentContinuity>>,
}

impl TemperamentContinuityStore for StubTemperamentContinuityStore {
    fn get(&self, _scope_id: &str) -> Result<Option<TemperamentContinuity>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, continuity: &TemperamentContinuity) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(continuity.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubInnerConflictStore {
    value: Mutex<Option<InnerConflict>>,
}

impl InnerConflictStore for StubInnerConflictStore {
    fn get(&self, _scope_id: &str) -> Result<Option<InnerConflict>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, conflict: &InnerConflict) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(conflict.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingFeltSignificanceStore {
    value: Mutex<Option<FeltSignificance>>,
    get_calls: AtomicU32,
}

impl CountingFeltSignificanceStore {
    fn with_value(value: FeltSignificance) -> Self {
        Self {
            value: Mutex::new(Some(value)),
            get_calls: AtomicU32::new(0),
        }
    }

    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl FeltSignificanceStore for CountingFeltSignificanceStore {
    fn get(&self, _scope_id: &str) -> Result<Option<FeltSignificance>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, significance: &FeltSignificance) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(significance.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingTemperamentContinuityStore {
    value: Mutex<Option<TemperamentContinuity>>,
    get_calls: AtomicU32,
}

impl CountingTemperamentContinuityStore {
    fn with_value(value: TemperamentContinuity) -> Self {
        Self {
            value: Mutex::new(Some(value)),
            get_calls: AtomicU32::new(0),
        }
    }

    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl TemperamentContinuityStore for CountingTemperamentContinuityStore {
    fn get(&self, _scope_id: &str) -> Result<Option<TemperamentContinuity>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, continuity: &TemperamentContinuity) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(continuity.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingInnerConflictStore {
    value: Mutex<Option<InnerConflict>>,
    get_calls: AtomicU32,
}

impl CountingInnerConflictStore {
    fn with_value(value: InnerConflict) -> Self {
        Self {
            value: Mutex::new(Some(value)),
            get_calls: AtomicU32::new(0),
        }
    }

    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl InnerConflictStore for CountingInnerConflictStore {
    fn get(&self, _scope_id: &str) -> Result<Option<InnerConflict>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, conflict: &InnerConflict) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(conflict.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

impl LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(
        &self,
        _drafts: &[crate::memory::LongTermMemoryDraft],
        _now_secs: u64,
    ) -> Result<usize> {
        unreachable!()
    }

    fn list(&self, _limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn recall(
        &self,
        query: &str,
        _chat_id: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        *self.last_query.lock().unwrap_or_else(|e| e.into_inner()) = Some(query.to_string());
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn get(&self, _id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .first()
            .cloned())
    }

    fn delete(&self, _id: &str) -> Result<bool> {
        unreachable!()
    }

    fn delete_slot(&self, _slot: &LongTermMemorySlot) -> Result<bool> {
        unreachable!()
    }

    fn count(&self) -> Result<usize> {
        Ok(self.entries.lock().unwrap_or_else(|e| e.into_inner()).len())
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

    fn set(&self, _chat_id: &str, _state: &ExecutionState) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubActiveWorkStore {
    record: Mutex<Option<ActiveWorkRecord>>,
}

impl ActiveWorkStore for StubActiveWorkStore {
    fn get(&self, _chat_id: &str) -> Result<Option<ActiveWorkRecord>> {
        Ok(self
            .record
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn set(&self, _chat_id: &str, record: &ActiveWorkRecord) -> Result<()> {
        *self.record.lock().unwrap_or_else(|e| e.into_inner()) = Some(record.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.record.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

fn stub_active_work_store_from_state(
    state: &ExecutionState,
    user_request: &str,
) -> StubActiveWorkStore {
    StubActiveWorkStore {
        record: Mutex::new(ActiveWorkRecord::from_interactive_execution_state(
            state,
            user_request,
        )),
    }
}

#[derive(Default)]
struct StubTaskRunStore;

impl crate::task_execution::TaskRunStore for StubTaskRunStore {
    fn get(&self, _run_id: &str) -> Result<Option<crate::task_execution::TaskRunRecord>> {
        Ok(None)
    }

    fn upsert(&self, _record: &crate::task_execution::TaskRunRecord) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, _limit: usize) -> Result<Vec<crate::task_execution::TaskRunRecord>> {
        Ok(Vec::new())
    }

    fn list_active_for_chat(
        &self,
        _channel: &str,
        _chat_id: &str,
        _limit: usize,
    ) -> Result<Vec<crate::task_execution::TaskRunRecord>> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StubActiveTaskRunStore {
    active: Mutex<Vec<crate::task_execution::TaskRunRecord>>,
}

impl crate::task_execution::TaskRunStore for StubActiveTaskRunStore {
    fn get(&self, run_id: &str) -> Result<Option<crate::task_execution::TaskRunRecord>> {
        Ok(self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|record| record.run.run_id == run_id)
            .cloned())
    }

    fn upsert(&self, _record: &crate::task_execution::TaskRunRecord) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<crate::task_execution::TaskRunRecord>> {
        Ok(self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::task_execution::TaskRunRecord>> {
        Ok(self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|record| {
                record.run.source_channel == channel
                    && record.run.source_chat_id == chat_id
                    && record.run.status.is_active()
            })
            .take(limit)
            .cloned()
            .collect())
    }
}

#[derive(Default)]
struct StubTaskArtifactStore;

impl crate::task_execution::TaskArtifactStore for StubTaskArtifactStore {
    fn put(&self, _record: &crate::task_execution::TaskArtifactRecord) -> Result<()> {
        Ok(())
    }

    fn list_for_run(
        &self,
        _run_id: &str,
        _limit: usize,
    ) -> Result<Vec<crate::task_execution::TaskArtifactRecord>> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StubTaskLearningStore;

impl crate::task_execution::TaskLearningStore for StubTaskLearningStore {
    fn get(&self, _learning_id: &str) -> Result<Option<crate::task_execution::TaskLearningRecord>> {
        Ok(None)
    }

    fn upsert(&self, _record: &crate::task_execution::TaskLearningRecord) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, _limit: usize) -> Result<Vec<crate::task_execution::TaskLearningRecord>> {
        Ok(Vec::new())
    }

    fn list_for_chat(
        &self,
        _channel: &str,
        _chat_id: &str,
        _limit: usize,
    ) -> Result<Vec<crate::task_execution::TaskLearningRecord>> {
        Ok(Vec::new())
    }

    fn list_for_run(
        &self,
        _run_id: &str,
        _limit: usize,
    ) -> Result<Vec<crate::task_execution::TaskLearningRecord>> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StubContinuityCapsuleStore {
    entries: Mutex<Vec<crate::memory::ContinuityCapsule>>,
    list_calls: Mutex<usize>,
}

impl crate::memory::ContinuityCapsuleStore for StubContinuityCapsuleStore {
    fn upsert_many(
        &self,
        drafts: &[crate::memory::ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<crate::memory::ContinuityCapsuleWriteOutcome> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Ok(crate::memory::apply_continuity_capsule_drafts(
            &mut guard, drafts, now_secs,
        ))
    }

    fn get(&self, capsule_id: &str) -> Result<Option<crate::memory::ContinuityCapsule>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|entry| entry.capsule_id == capsule_id)
            .cloned())
    }

    fn list(&self, limit: usize) -> Result<Vec<crate::memory::ContinuityCapsule>> {
        *self.list_calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn count(&self) -> Result<usize> {
        Ok(self.entries.lock().unwrap_or_else(|e| e.into_inner()).len())
    }
}

#[derive(Default)]
struct StubSelfModelStore {
    model: Mutex<Option<SelfModel>>,
}

impl SelfModelStore for StubSelfModelStore {
    fn get(&self, _chat_id: &str) -> Result<Option<SelfModel>> {
        Ok(self.model.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, model: &SelfModel) -> Result<()> {
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubSelfAuthoredCoreStore {
    core: Mutex<Option<SelfAuthoredCore>>,
}

impl SelfAuthoredCoreStore for StubSelfAuthoredCoreStore {
    fn get(&self, _scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        Ok(self.core.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, core: &SelfAuthoredCore) -> Result<()> {
        *self.core.lock().unwrap_or_else(|e| e.into_inner()) = Some(core.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.core.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct ErrorSelfAuthoredCoreStore;

impl SelfAuthoredCoreStore for ErrorSelfAuthoredCoreStore {
    fn get(&self, _scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        Err(Error::config(
            "prompt_self_authored_core",
            "self authored core unavailable",
        ))
    }

    fn set(&self, _scope_id: &str, _core: &SelfAuthoredCore) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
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

impl SubjectSoulRelationshipRuntimeReadStore for StubRelationshipConstitutionStore {
    fn get(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
    ) -> Result<Option<SubjectSoulRelationshipRuntimeInputV1>> {
        let Some(legacy) = self.value.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return Ok(None);
        };
        let disclosure_ceiling = match legacy.disclosure_allowance {
            crate::memory::RelationshipDisclosureAllowance::Closed => {
                crate::memory::RelationshipDisclosureCeilingV1::None
            }
            crate::memory::RelationshipDisclosureAllowance::ExplainedOnly => {
                crate::memory::RelationshipDisclosureCeilingV1::RefusalOnly
            }
            crate::memory::RelationshipDisclosureAllowance::SummaryOnly => {
                crate::memory::RelationshipDisclosureCeilingV1::GovernedSummary
            }
        };
        let clauses = crate::memory::RelationshipSourceClausesV1 {
            disclosure_ceiling,
            access_constraints: vec![
                crate::memory::RelationshipAccessConstraintV1::GovernedDisclosureOnly,
            ],
            truth_commitments: vec!["legacy test truth floor".to_string()],
            mutual_boundary_commitments: Vec::new(),
            repair_commitments: Vec::new(),
        };
        let counterparty_subject_id = "human:test".to_string();
        let mut contribution = crate::memory::RelationshipSourceContributionV1 {
            contributor_subject_id: counterparty_subject_id.clone(),
            clauses: clauses.clone(),
            provenance: crate::memory::RelationshipSourceProvenanceV1 {
                source:
                    crate::memory::RelationshipSourceAuthorityKindV1::HumanRelationshipCommitment,
                source_subject_id: counterparty_subject_id.clone(),
                source_asserted_at: Some(legacy.updated_at.max(1)),
                recorded_at: legacy.updated_at.max(1),
                evidence_digest: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
            },
            contribution_digest: String::new(),
        };
        contribution
            .refresh_digest()
            .map_err(|error| Error::config("typed_relationship_test_fixture", error.reason))?;
        let mut source = crate::memory::RelationshipSourceConstitutionV1 {
            schema_version: crate::memory::SUBJECT_SOUL_SCHEMA_VERSION,
            memory_space_id: "space:test".to_string(),
            relationship_id: relationship_id.to_string(),
            mounted_subject_id: mounted_subject_id.to_string(),
            counterparty_subject_ids: vec![counterparty_subject_id],
            revision: 1,
            supersedes_revision: None,
            state: crate::memory::RelationshipSourceStateV1::Active,
            clauses,
            contributions: vec![contribution],
            content_digest: String::new(),
        };
        source
            .refresh_digest()
            .map_err(|error| Error::config("typed_relationship_test_fixture", error.reason))?;
        Ok(Some(SubjectSoulRelationshipRuntimeInputV1 {
            source,
            current_material: None,
            stored_projection: None,
        }))
    }
}

struct FixedRelationshipRuntimeReadStore {
    input: SubjectSoulRelationshipRuntimeInputV1,
    calls: Mutex<Vec<(String, String)>>,
}

impl SubjectSoulRelationshipRuntimeReadStore for FixedRelationshipRuntimeReadStore {
    fn get(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
    ) -> Result<Option<SubjectSoulRelationshipRuntimeInputV1>> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((mounted_subject_id.to_string(), relationship_id.to_string()));
        Ok((self.input.source.mounted_subject_id == mounted_subject_id
            && self.input.source.relationship_id == relationship_id)
            .then(|| self.input.clone()))
    }
}

#[derive(Default)]
struct StubRelationshipPortfolioStore {
    value: Mutex<Option<crate::memory::RelationshipPortfolio>>,
}

impl RelationshipPortfolioStore for StubRelationshipPortfolioStore {
    fn get(&self, _scope_id: &str) -> Result<Option<crate::memory::RelationshipPortfolio>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, portfolio: &crate::memory::RelationshipPortfolio) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(portfolio.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubRelationshipTopologyStore {
    value: Mutex<Option<RelationshipTopology>>,
}

impl RelationshipTopologyStore for StubRelationshipTopologyStore {
    fn get(&self, _scope_id: &str) -> Result<Option<RelationshipTopology>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, topology: &RelationshipTopology) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(topology.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct CountingRelationshipTopologyStore {
    value: Mutex<Option<RelationshipTopology>>,
    get_calls: AtomicU32,
}

impl CountingRelationshipTopologyStore {
    fn get_calls(&self) -> u32 {
        self.get_calls.load(Ordering::Relaxed)
    }
}

impl RelationshipTopologyStore for CountingRelationshipTopologyStore {
    fn get(&self, _scope_id: &str) -> Result<Option<RelationshipTopology>> {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _scope_id: &str, topology: &RelationshipTopology) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(topology.clone());
        Ok(())
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubPrivateDocStore {
    workspace: Mutex<Option<PrivateDocWorkspace>>,
}

impl PrivateDocStore for StubPrivateDocStore {
    fn get(&self, _chat_id: &str) -> Result<Option<PrivateDocWorkspace>> {
        Ok(self
            .workspace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn set(&self, _chat_id: &str, workspace: &PrivateDocWorkspace) -> Result<()> {
        *self.workspace.lock().unwrap_or_else(|e| e.into_inner()) = Some(workspace.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.workspace.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[derive(Default)]
struct StubPrivateGardenStore {
    docs: Mutex<Vec<PrivateGardenDoc>>,
}

impl PrivateGardenStore for StubPrivateGardenStore {
    fn list(&self, _chat_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        Ok(self
            .docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .take(limit)
            .map(|doc| PrivateGardenDocRecord {
                path: doc.path.clone(),
                updated_at: doc.updated_at,
                revision: doc.revision,
                bytes: doc.content.len(),
                preview: crate::memory::private_garden::build_private_garden_preview(&doc.content),
            })
            .collect())
    }

    fn read(&self, _chat_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        Ok(self
            .docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|doc| doc.path == doc_path)
            .cloned())
    }

    fn write(
        &self,
        _chat_id: &str,
        _doc_path: &str,
        _content: &str,
        _now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        unreachable!()
    }

    fn delete(&self, _chat_id: &str, _doc_path: &str) -> Result<bool> {
        unreachable!()
    }

    fn move_doc(
        &self,
        _chat_id: &str,
        _from_path: &str,
        _to_path: &str,
        _now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        unreachable!()
    }
}

#[derive(Default)]
struct ErrorPrivateGardenStore;

impl PrivateGardenStore for ErrorPrivateGardenStore {
    fn list(&self, _chat_id: &str, _limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        Err(Error::config(
            "prompt_private_garden",
            "private garden unavailable",
        ))
    }

    fn read(&self, _chat_id: &str, _doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        Err(Error::config(
            "prompt_private_garden",
            "private garden unavailable",
        ))
    }

    fn write(
        &self,
        _chat_id: &str,
        _doc_path: &str,
        _content: &str,
        _now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        unreachable!()
    }

    fn delete(&self, _chat_id: &str, _doc_path: &str) -> Result<bool> {
        unreachable!()
    }

    fn move_doc(
        &self,
        _chat_id: &str,
        _from_path: &str,
        _to_path: &str,
        _now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        unreachable!()
    }
}

#[derive(Default)]
struct ScopedPrivateGardenStore {
    docs_by_scope: Mutex<BTreeMap<String, Vec<PrivateGardenDoc>>>,
    scope_calls: Mutex<Vec<String>>,
}

impl PrivateGardenStore for ScopedPrivateGardenStore {
    fn list(&self, chat_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        self.scope_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(chat_id.to_string());
        Ok(self
            .docs_by_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .rev()
            .take(limit)
            .map(|doc| PrivateGardenDocRecord {
                path: doc.path,
                updated_at: doc.updated_at,
                revision: doc.revision,
                bytes: doc.content.len(),
                preview: crate::memory::private_garden::build_private_garden_preview(&doc.content),
            })
            .collect())
    }

    fn read(&self, chat_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        self.scope_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(chat_id.to_string());
        Ok(self
            .docs_by_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat_id)
            .and_then(|docs| docs.iter().find(|doc| doc.path == doc_path).cloned()))
    }

    fn write(
        &self,
        _chat_id: &str,
        _doc_path: &str,
        _content: &str,
        _now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        unreachable!()
    }

    fn delete(&self, _chat_id: &str, _doc_path: &str) -> Result<bool> {
        unreachable!()
    }

    fn move_doc(
        &self,
        _chat_id: &str,
        _from_path: &str,
        _to_path: &str,
        _now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        unreachable!()
    }
}

#[derive(Default)]
struct StubRemindAtStore;

impl crate::memory::RemindAtStore for StubRemindAtStore {
    fn get(
        &self,
        _channel: &str,
        _chat_id: &str,
        _id: &str,
    ) -> Result<Option<crate::reminder::ReminderItem>> {
        Ok(None)
    }

    fn upsert(&self, _reminder: &crate::reminder::ReminderItem) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn list_due(
        &self,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>> {
        Ok(Vec::new())
    }

    fn delete_due(&self, _reminder: &crate::reminder::ReminderItem) -> Result<bool> {
        Ok(false)
    }

    fn list_upcoming(
        &self,
        _channel: &str,
        _chat_id: &str,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>> {
        Ok(Vec::new())
    }
}

struct ErrorRemindAtStore;

impl crate::memory::RemindAtStore for ErrorRemindAtStore {
    fn get(
        &self,
        _channel: &str,
        _chat_id: &str,
        _id: &str,
    ) -> Result<Option<crate::reminder::ReminderItem>> {
        Ok(None)
    }

    fn upsert(&self, _reminder: &crate::reminder::ReminderItem) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn list_due(
        &self,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>> {
        Ok(Vec::new())
    }

    fn delete_due(&self, _reminder: &crate::reminder::ReminderItem) -> Result<bool> {
        Ok(false)
    }

    fn list_upcoming(
        &self,
        _channel: &str,
        _chat_id: &str,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> Result<Vec<crate::reminder::ReminderItem>> {
        Err(crate::error::Error::config(
            "world_snapshot_reminders",
            "store unreadable",
        ))
    }
}

#[derive(Default)]
struct StubTaskStore;

impl TaskStore for StubTaskStore {
    fn list(&self, _channel: &str, _chat_id: &str, _query: TaskQuery) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn list_due_unnotified(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(&self, _task: &TaskItem, _notified_at_unix_secs: u64) -> Result<bool> {
        Ok(false)
    }
}

struct ErrorTaskStore;

impl TaskStore for ErrorTaskStore {
    fn list(&self, _channel: &str, _chat_id: &str, _query: TaskQuery) -> Result<Vec<TaskItem>> {
        Err(crate::error::Error::config(
            "world_snapshot_tasks",
            "store unreadable",
        ))
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn list_due_unnotified(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(&self, _task: &TaskItem, _notified_at_unix_secs: u64) -> Result<bool> {
        Ok(false)
    }
}

fn make_active_task_run(
    run_id: &str,
    goal: &str,
    step_title: &str,
) -> crate::task_execution::TaskRunRecord {
    crate::task_execution::TaskRunRecord {
        run: crate::task_execution::TaskRun {
            run_id: run_id.to_string(),
            kind: crate::task_execution::TaskRunKind::TaskExecution,
            source_channel: "chat_channel".to_string(),
            source_chat_id: "chat-1".to_string(),
            user_request: goal.to_string(),
            title: goal.to_string(),
            status: crate::task_execution::TaskRunStatus::Running,
            current_step_id: "s01".to_string(),
            planner_reason: "needs a structured run".to_string(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: 10,
            updated_at: 10,
            finished_at: 0,
        },
        plan: crate::task_execution::TaskPlan {
            goal: goal.to_string(),
            completion_definition: "Close the current work cleanly.".to_string(),
            risk_notes: Vec::new(),
            ordered_steps: vec![crate::task_execution::TaskStep {
                step_id: "s01".to_string(),
                title: step_title.to_string(),
                instruction: "Continue the current task chain.".to_string(),
                status: crate::task_execution::TaskStepStatus::Running,
                tool_budget: 2,
                retry_budget: 1,
                expected_artifacts: Vec::new(),
                review_criteria: Vec::new(),
                attempt_count: 1,
                last_result_summary: String::new(),
                last_review_summary: String::new(),
                started_at: 10,
                finished_at: 0,
            }],
        },
    }
}

#[derive(Debug)]
struct PromptProjectionRegressionObservation {
    case_name: &'static str,
    intent: PromptRecallIntent,
    active_order_ok: bool,
    governed_order_ok: bool,
    passed: bool,
}

fn observe_prompt_projection_case(
    case_name: &'static str,
    mut context: PromptMemoryContext,
    expected_intent: PromptRecallIntent,
    active_order: &[&str],
    governed_order: &[&str],
) -> PromptProjectionRegressionObservation {
    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 2048);
    let active = groups.active_task_context_text.unwrap_or_default();
    let governed = groups.governed_memory_evidence_text.unwrap_or_default();
    let intent = context.recall_router.intent;
    let active_order_ok = active_order.is_empty() || fragments_follow_order(&active, active_order);
    let governed_order_ok =
        governed_order.is_empty() || fragments_follow_order(&governed, governed_order);
    let passed = intent == expected_intent && active_order_ok && governed_order_ok;
    PromptProjectionRegressionObservation {
        case_name,
        intent,
        active_order_ok,
        governed_order_ok,
        passed,
    }
}

fn fragments_follow_order(text: &str, fragments: &[&str]) -> bool {
    let mut last_pos = 0usize;
    for (index, fragment) in fragments.iter().enumerate() {
        let Some(pos) = text.find(fragment) else {
            return false;
        };
        if index > 0 && pos < last_pos {
            return false;
        }
        last_pos = pos;
    }
    true
}

fn continuity_router_context_for_regression() -> PromptMemoryContext {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![SessionMessage::synthetic(
            "user".to_string(),
            "继续".to_string(),
        )]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("continue the memory router work".to_string(), 2))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "memory-router".to_string(),
            kind: LongTermMemoryKind::Project,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "memory router".to_string(),
            content: "Canonical summary for the memory router project.".to_string(),
            keywords: vec!["memory".to_string(), "router".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Dynamic,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 2,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-06.md".to_string(),
            "Archive note: memory router handoff still needs the recall order fixed.".to_string(),
        )]),
    };
    let execution_state_store = StubExecutionStateStore {
        state: Mutex::new(Some(ExecutionState {
            status: ExecutionStatus::Active,
            goal: "Close recall router".to_string(),
            progress: "capsule exists".to_string(),
            blocker: String::new(),
            next_action: "wire it into prompt assembly".to_string(),
            last_output: String::new(),
            updated_at: 5,
            ..ExecutionState::default()
        })),
    };
    let task_run_store = StubActiveTaskRunStore {
        active: Mutex::new(vec![make_active_task_run(
            "run-router",
            "Close recall router",
            "Route continuity capsule into the prompt",
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                run_id: "run-router".to_string(),
                topic: "memory router".to_string(),
                summary: "Continue the recall-router work without reopening prior analysis."
                    .to_string(),
                next_step: "Move capsule recall into Active Task Context.".to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &continuity_capsule_store,
    })
}

fn procedural_router_context_for_regression() -> PromptMemoryContext {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("reuse the proven release patch flow".to_string(), 3))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "project-release".to_string(),
            kind: LongTermMemoryKind::Project,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "release".to_string(),
            content: "Project release state is stable.".to_string(),
            keywords: vec!["release".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::Medium,
            freshness: crate::memory::LongTermMemoryFreshness::Dynamic,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-05.md".to_string(),
            "Archive evidence: the release patch flow previously succeeded after checklist verification."
                .to_string(),
        )]),
    };
    let skill_storage = StubSkillStorage::default();
    crate::skills::upsert_runtime_skill(
        &skill_storage,
        &crate::skills::RuntimeSkillWrite {
            name: String::new(),
            topic: "release patch".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Use the proved release patch sequence.".to_string(),
            content: "- validate diff\n- run targeted tests\n- ship release patch".to_string(),
            citations: vec!["task_learning:release_patch".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 10,
        },
    )
    .unwrap();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                topic: "release patch".to_string(),
                summary: "The last run proved the patch flow and left a reusable handoff."
                    .to_string(),
                next_step: "Reuse the proven flow before improvising.".to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "按之前的 release patch 流程继续",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    })
}

fn evidence_router_context_for_regression() -> PromptMemoryContext {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "network-outage-summary".to_string(),
            kind: LongTermMemoryKind::Fact,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "network outage".to_string(),
            content: "Stable outage summary for the April incident.".to_string(),
            keywords: vec!["network".to_string(), "outage".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::Medium,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-04.md".to_string(),
            "Raw incident archive: network outage log excerpt with packet loss timeline and operator notes."
                .to_string(),
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                topic: "incident handoff".to_string(),
                summary: "Recent investigation stayed open around the network outage timeline."
                    .to_string(),
                next_step: "Use archive evidence before asserting a cleaned canonical summary."
                    .to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "把那次 network outage 的原始记录翻出来",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &continuity_capsule_store,
    })
}

fn factual_router_context_for_regression() -> PromptMemoryContext {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "profile-owner-timezone".to_string(),
            kind: LongTermMemoryKind::Profile,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "owner_timezone".to_string(),
            content: "Owner timezone is Asia/Shanghai.".to_string(),
            keywords: vec!["owner".to_string(), "timezone".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-03.md".to_string(),
            "Archive evidence: timezone handoff note captured during a travel setup conversation."
                .to_string(),
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                topic: "owner timezone".to_string(),
                summary: "Recent travel prep mentioned keeping timezone assumptions aligned."
                    .to_string(),
                next_step: "Use the canonical fact first when answering timezone questions."
                    .to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "[profile.owner timezone]",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &continuity_capsule_store,
    })
}

mod part1;
mod part2;
