use crate::agent::ActiveWorkStore;
use crate::error::Result;
use crate::memory::{
    AutonomyStrategy, ContinuityCapsuleStore, ConversationTranscriptStore, CoreRevisionLedger,
    ExecutionState, FeltSignificance, InnerConflict, InnerLife, LongTermMemoryExtractionState,
    MemoryStore, MentalPrivacyState, OuterVoice, PrivateDocWorkspace, PrivateGardenStore,
    RelationshipConstitution, RelationshipPortfolio, RelationshipTopology, RemindAtStore,
    ScopedRecordStore, SelfAuthoredCore, SelfContinuity, SelfModel, SessionSummaryStore,
    TemperamentContinuity, TurnContinuityEvidenceStore, TurnLedgerStore, WorldSense,
};
use crate::task::TaskStore;
use crate::task_execution::{TaskArtifactStore, TaskLearningStore, TaskRunStore};
use std::sync::Arc;

mod memory_operator_surface;
pub use memory_operator_surface::*;

#[derive(Debug)]
pub enum ResponseBody {
    Heap(Vec<u8>),
}

impl ResponseBody {
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Heap(bytes) => bytes.as_slice(),
        }
    }
}

impl AsRef<[u8]> for ResponseBody {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

pub trait SkillMetaStore: Send + Sync {
    fn read_meta(&self) -> Result<(Vec<String>, Vec<String>)>;
    fn write_meta(&self, order: &[String], disabled: &[String]) -> Result<()>;
}

pub trait SkillStorage: Send + Sync {
    fn list_names(&self) -> Result<Vec<String>>;
    fn read(&self, name: &str) -> Result<Vec<u8>>;
    fn write(&self, name: &str, content: &[u8]) -> Result<()>;
    fn remove(&self, name: &str) -> Result<()>;
}

pub trait StateFs: Send + Sync {
    fn read(&self, rel_path: &str) -> Result<Option<Vec<u8>>>;
    fn write(&self, rel_path: &str, data: &[u8]) -> Result<()>;
    fn remove(&self, rel_path: &str) -> Result<()>;
    fn list_dir(&self, _rel_path: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySystemKind {
    Standalone,
    SdkEmbedded,
}

impl MemorySystemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::SdkEmbedded => "sdk_embedded",
        }
    }
}

pub trait Platform: Send + Sync {
    fn memory_system_kind(&self) -> MemorySystemKind {
        MemorySystemKind::Standalone
    }

    fn runtime_lifecycle_event_sink(&self) -> Arc<dyn crate::runtime::RuntimeLifecycleEventSink> {
        Arc::new(crate::runtime::NoopRuntimeLifecycleEventSink)
    }

    fn runtime_resource_probe(&self) -> Arc<dyn crate::resource::RuntimeResourceProbe> {
        Arc::new(crate::resource::UnavailableRuntimeResourceProbe::default())
    }

    fn state_fs(&self) -> Arc<dyn StateFs>;
    fn skill_storage(&self) -> Arc<dyn SkillStorage>;
    fn skill_meta_store(&self) -> Arc<dyn SkillMetaStore>;
    fn active_work_store(&self) -> Arc<dyn ActiveWorkStore>;
    fn memory_store(&self) -> Arc<dyn MemoryStore>;
    fn conversation_transcript_store(&self) -> Arc<dyn ConversationTranscriptStore>;
    fn session_summary_store(&self) -> Arc<dyn SessionSummaryStore>;
    fn long_term_memory_extraction_state_store(
        &self,
    ) -> Arc<dyn ScopedRecordStore<LongTermMemoryExtractionState>>;
    fn continuity_capsule_store(&self) -> Arc<dyn ContinuityCapsuleStore>;
    fn turn_ledger_store(&self) -> Arc<dyn TurnLedgerStore>;
    fn self_model_store(&self) -> Arc<dyn ScopedRecordStore<SelfModel>>;
    fn self_authored_core_store(&self) -> Arc<dyn ScopedRecordStore<SelfAuthoredCore>>;
    fn core_revision_ledger_store(&self) -> Arc<dyn ScopedRecordStore<CoreRevisionLedger>>;
    fn self_continuity_store(&self) -> Arc<dyn ScopedRecordStore<SelfContinuity>>;
    fn relationship_constitution_store(
        &self,
    ) -> Arc<dyn ScopedRecordStore<RelationshipConstitution>>;
    fn relationship_portfolio_store(&self) -> Arc<dyn ScopedRecordStore<RelationshipPortfolio>>;
    fn relationship_topology_store(&self) -> Arc<dyn ScopedRecordStore<RelationshipTopology>>;
    fn execution_state_store(&self) -> Arc<dyn ScopedRecordStore<ExecutionState>>;
    fn world_sense_store(&self) -> Arc<dyn ScopedRecordStore<WorldSense>>;
    fn outer_voice_store(&self) -> Arc<dyn ScopedRecordStore<OuterVoice>>;
    fn autonomy_strategy_store(&self) -> Arc<dyn ScopedRecordStore<AutonomyStrategy>>;
    fn inner_life_store(&self) -> Arc<dyn ScopedRecordStore<InnerLife>>;
    fn felt_significance_store(&self) -> Arc<dyn ScopedRecordStore<FeltSignificance>>;
    fn temperament_continuity_store(&self) -> Arc<dyn ScopedRecordStore<TemperamentContinuity>>;
    fn inner_conflict_store(&self) -> Arc<dyn ScopedRecordStore<InnerConflict>>;
    fn mental_privacy_store(&self) -> Arc<dyn ScopedRecordStore<MentalPrivacyState>>;
    fn private_doc_store(&self) -> Arc<dyn ScopedRecordStore<PrivateDocWorkspace>>;
    fn private_garden_store(&self) -> Arc<dyn PrivateGardenStore>;
    fn turn_continuity_evidence_store(&self) -> Arc<dyn TurnContinuityEvidenceStore>;
    fn remind_at_store(&self) -> Arc<dyn RemindAtStore>;
    fn task_store(&self) -> Arc<dyn TaskStore>;
    fn task_run_store(&self) -> Arc<dyn TaskRunStore>;
    fn task_artifact_store(&self) -> Arc<dyn TaskArtifactStore>;
    fn task_learning_store(&self) -> Arc<dyn TaskLearningStore>;
}
