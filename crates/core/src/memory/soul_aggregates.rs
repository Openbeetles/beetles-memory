//! 灵魂四聚合根与单一 `SoulPlaneStore` 契约（SPEH1）。
//!
//! 保留 100% 灵魂治理（`SelfAuthoredCore` / `CoreRevisionLedger` / `AutonomyStrategy` / `WorldSense`）、
//! 主体内在连续体（`SelfModel` / `SelfContinuity` / `InnerLife` / `InnerConflict` / `FeltSignificance` /
//! `TemperamentContinuity` / `PrivateDocWorkspace`）、关系边界覆盖层（`RelationshipPortfolio` /
//! `RelationshipTopology` / `MentalPrivacyState` / `OuterVoice`）与 `PrivateGarden` 精确零泄漏私域。

use crate::error::Result;
use serde::{Deserialize, Serialize};

use super::{
    AutonomyStrategy, CoreRevisionLedger, FeltSignificance, InnerConflict, InnerLife,
    MentalPrivacyState, OuterVoice, PrivateDocWorkspace, PrivateGardenDoc, PrivateGardenDocRecord,
    RelationshipPortfolio, RelationshipTopology, SelfAuthoredCore, SelfContinuity, SelfModel,
    TemperamentContinuity, WorldSense,
};

pub const SOUL_AGGREGATE_SCHEMA_VERSION: u32 = 1;
pub const SOUL_CONSTITUTIONAL_ROOT_NAMESPACE: &str = "soul_constitutional_roots";
pub const SUBJECT_INWARD_RECORD_NAMESPACE: &str = "subject_inward_records";
pub const SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE: &str = "subject_relationship_overlays";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoulPulseStateV1 {
    #[serde(default)]
    pub substantive_turns_since_l1: u32,
    #[serde(default)]
    pub last_l0_pulse_at: u64,
    #[serde(default)]
    pub last_l1_pulse_at: u64,
    #[serde(default)]
    pub last_l2_review_at: u64,
}

/// 聚合根 1：空间/主体级低频宪法与自治根。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoulConstitutionalRootV1 {
    pub schema_version: u32,
    #[serde(default)]
    pub self_authored_core: Option<Box<SelfAuthoredCore>>,
    #[serde(default)]
    pub core_revision_ledger: Option<Box<CoreRevisionLedger>>,
    #[serde(default)]
    pub autonomy_strategy: Option<Box<AutonomyStrategy>>,
    #[serde(default)]
    pub world_sense: Option<Box<WorldSense>>,
}

impl Default for SoulConstitutionalRootV1 {
    fn default() -> Self {
        Self {
            schema_version: SOUL_AGGREGATE_SCHEMA_VERSION,
            self_authored_core: None,
            core_revision_ledger: None,
            autonomy_strategy: None,
            world_sense: None,
        }
    }
}

/// 聚合根 2：主体内在连续体与 `SoulPulseV1` 节拍计数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectInwardRecordV1 {
    pub schema_version: u32,
    #[serde(default)]
    pub self_model: Option<Box<SelfModel>>,
    #[serde(default)]
    pub self_continuity: Option<Box<SelfContinuity>>,
    #[serde(default)]
    pub inner_life: Option<Box<InnerLife>>,
    #[serde(default)]
    pub felt_significance: Option<Box<FeltSignificance>>,
    #[serde(default)]
    pub temperament_continuity: Option<Box<TemperamentContinuity>>,
    #[serde(default)]
    pub inner_conflict: Option<Box<InnerConflict>>,
    #[serde(default)]
    pub private_doc: Option<Box<PrivateDocWorkspace>>,
    #[serde(default)]
    pub pulse_state: SoulPulseStateV1,
}

impl Default for SubjectInwardRecordV1 {
    fn default() -> Self {
        Self {
            schema_version: SOUL_AGGREGATE_SCHEMA_VERSION,
            self_model: None,
            self_continuity: None,
            inner_life: None,
            felt_significance: None,
            temperament_continuity: None,
            inner_conflict: None,
            private_doc: None,
            pulse_state: SoulPulseStateV1::default(),
        }
    }
}

/// 聚合根 3：空间级关系总览与当前会话关系边界/外在表达覆盖层。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectRelationshipOverlayV1 {
    pub schema_version: u32,
    #[serde(default)]
    pub portfolio: Option<Box<RelationshipPortfolio>>,
    #[serde(default)]
    pub topology: Option<Box<RelationshipTopology>>,
    #[serde(default)]
    pub mental_privacy: Option<Box<MentalPrivacyState>>,
    #[serde(default)]
    pub outer_voice: Option<Box<OuterVoice>>,
}

impl Default for SubjectRelationshipOverlayV1 {
    fn default() -> Self {
        Self {
            schema_version: SOUL_AGGREGATE_SCHEMA_VERSION,
            portfolio: None,
            topology: None,
            mental_privacy: None,
            outer_voice: None,
        }
    }
}

/// 单一内部灵魂存储平面接口（聚合根 1~3 + 聚合根 4 `PrivateGarden`）。
pub trait SoulPlaneStore {
    fn read_constitutional_root(
        &self,
        subject_id: &str,
    ) -> Result<Option<SoulConstitutionalRootV1>>;
    fn write_constitutional_root(
        &self,
        subject_id: &str,
        value: Option<&SoulConstitutionalRootV1>,
    ) -> Result<()>;

    fn read_inward_record(&self, subject_id: &str) -> Result<Option<SubjectInwardRecordV1>>;
    fn write_inward_record(
        &self,
        subject_id: &str,
        value: Option<&SubjectInwardRecordV1>,
    ) -> Result<()>;

    fn read_relationship_overlay(
        &self,
        scope_key: &str,
    ) -> Result<Option<SubjectRelationshipOverlayV1>>;
    fn write_relationship_overlay(
        &self,
        scope_key: &str,
        value: Option<&SubjectRelationshipOverlayV1>,
    ) -> Result<()>;

    fn list_private_garden(
        &self,
        subject_id: &str,
        limit: usize,
    ) -> Result<Vec<PrivateGardenDocRecord>>;
    fn read_private_garden(&self, subject_id: &str, path: &str)
        -> Result<Option<PrivateGardenDoc>>;
    fn write_private_garden(
        &self,
        subject_id: &str,
        path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<PrivateGardenDocRecord>;
    fn delete_private_garden(&self, subject_id: &str, path: &str) -> Result<bool>;
}
