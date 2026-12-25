use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

use super::LongTermControlOperation;

pub const MEMORY_MUTATION_RECEIPT_SCHEMA_VERSION: u32 = 1;
pub const MEMORY_MUTATION_RECEIPT_NAMESPACE: &str = "memory_mutation_receipts";
pub const MEMORY_MUTATION_AUDIT_NAMESPACE: &str = "memory_mutation_audits";
const OPERATION_STORAGE_KEY_DOMAIN: &str = "memory_mutation_operation_storage_key_v2";
const OPERATION_ID_DIGEST_DOMAIN: &str = "memory_mutation_operation_id_v1";
const MAX_OPERATION_COMPONENT_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMutationOperationIdentity {
    operation_id_digest: String,
    mounted_incarnation: u64,
    actor_incarnation: u64,
    memory_space_id: String,
    mounted_subject_id: String,
    actor_subject_id: String,
    operation_kind: MemoryMutationOperationKind,
}

impl MemoryMutationOperationIdentity {
    pub fn for_subjects(
        operation_id: impl Into<String>,
        mounted: &super::authorization::SubjectRef,
        actor: &super::authorization::SubjectRef,
        kind: MemoryMutationOperationKind,
    ) -> Result<Self> {
        if mounted.space_id != actor.space_id || mounted.incarnation == 0 || actor.incarnation == 0
        {
            return Err(Error::invalid_input(
                "mutation_operation_identity",
                "invalid subject instances",
            ));
        }
        let mut identity = Self::new(
            operation_id,
            &mounted.space_id,
            &mounted.subject_id,
            &actor.subject_id,
            kind,
        )?;
        identity.mounted_incarnation = mounted.incarnation;
        identity.actor_incarnation = actor.incarnation;
        Ok(identity)
    }

    /// Bind a caller's logical identity to a verified runtime without rehashing
    /// the operation ID. An already-bound request must belong to these instances.
    pub fn bind_runtime_subjects(
        mut self,
        public: &super::SubjectScopedRuntime,
        bound: &super::PrivateFactScope,
    ) -> Result<Self> {
        self.validate_contract()?;
        let mounted = bound.mounted();
        let actor = bound.actor();
        if self.memory_space_id != public.memory_space_id
            || self.memory_space_id != mounted.space_id
            || self.mounted_subject_id != public.mounted_subject_id
            || self.actor_subject_id != public.actor_subject_id
            || public.relationship_scope.as_ref() != bound.relationship()
            || (self.mounted_incarnation != 0
                && (self.mounted_incarnation != mounted.incarnation
                    || self.actor_incarnation != actor.incarnation))
        {
            return Err(Error::conflict(
                "mutation_operation_identity",
                "operation_subject_mismatch",
            ));
        }
        self.mounted_subject_id.clone_from(&mounted.subject_id);
        self.actor_subject_id.clone_from(&actor.subject_id);
        self.mounted_incarnation = mounted.incarnation;
        self.actor_incarnation = actor.incarnation;
        self.validate_contract()?;
        Ok(self)
    }

    pub fn mounted_incarnation(&self) -> u64 {
        self.mounted_incarnation
    }
    pub fn actor_incarnation(&self) -> u64 {
        self.actor_incarnation
    }

    /// For non-instance operations. Mounted operations must use for_subjects.

    pub fn new(
        operation_id: impl Into<String>,
        memory_space_id: impl Into<String>,
        mounted_subject_id: impl Into<String>,
        actor_subject_id: impl Into<String>,
        operation_kind: MemoryMutationOperationKind,
    ) -> Result<Self> {
        let operation_id = operation_id.into();
        validate_component(&operation_id, "operation_id")?;
        let identity = Self {
            mounted_incarnation: 0,
            actor_incarnation: 0,
            operation_id_digest: domain_separated_sha256(
                OPERATION_ID_DIGEST_DOMAIN,
                &[operation_id.as_bytes()],
            ),
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: mounted_subject_id.into(),
            actor_subject_id: actor_subject_id.into(),
            operation_kind,
        };
        identity.validate_contract()?;
        Ok(identity)
    }

    pub fn operation_id_digest(&self) -> &str {
        &self.operation_id_digest
    }

    pub fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    pub fn mounted_subject_id(&self) -> &str {
        &self.mounted_subject_id
    }

    pub fn actor_subject_id(&self) -> &str {
        &self.actor_subject_id
    }

    pub fn operation_kind(&self) -> MemoryMutationOperationKind {
        self.operation_kind
    }

    pub fn storage_key(&self) -> String {
        let operation_kind = self.operation_kind.canonical_key();
        domain_separated_sha256(
            OPERATION_STORAGE_KEY_DOMAIN,
            &[
                self.memory_space_id.as_bytes(),
                self.mounted_subject_id.as_bytes(),
                self.mounted_incarnation.to_be_bytes().as_slice(),
                self.actor_subject_id.as_bytes(),
                self.actor_incarnation.to_be_bytes().as_slice(),
                operation_kind.as_bytes(),
                self.operation_id_digest.as_bytes(),
            ],
        )
    }

    pub fn validate_contract(&self) -> Result<()> {
        if (self.mounted_incarnation == 0) != (self.actor_incarnation == 0) {
            return Err(Error::invalid_input(
                "mutation_operation_identity",
                "incomplete instance binding",
            ));
        }
        validate_sha256_digest(&self.operation_id_digest, "operation_id_digest")?;
        validate_component(&self.memory_space_id, "memory_space_id")?;
        validate_component(&self.mounted_subject_id, "mounted_subject_id")?;
        validate_component(&self.actor_subject_id, "actor_subject_id")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "plane", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryMutationOperationKind {
    RetiredSubjectResidueErase,
    RuntimeSkillErase,
    ContinuityCapsuleErase,
    VisualMemoryWithdrawal,
    Write,
    ConversationCompaction,
    CreateConversation,
    UpdateConversationMeta,
    BeginTurn,
    AppendTurnItems,
    FinishTurn,
    RecordWorkMilestone,
    LongTermControl { operation: LongTermControlOperation },
    SoulEvidence,
    SoulProvision,
    SoulRevision,
    SoulArchive,
    SoulRestore,
    SoulReset,
    SoulReseed,
    SoulDelete,
    RelationshipControl,
    ProceduralLearning,
    ProceduralLifecycle,
    ProceduralProducerControl,
    GovernanceCredentialRecovery,
    GovernanceProviderPermissionRecovery,
}

impl MemoryMutationOperationKind {
    pub fn canonical_key(self) -> String {
        match self {
            Self::RetiredSubjectResidueErase => "retired_subject_residue_erase".to_string(),
            Self::RuntimeSkillErase => "runtime_skill_erase".to_string(),
            Self::ContinuityCapsuleErase => "continuity_capsule_erase".to_string(),
            Self::VisualMemoryWithdrawal => "visual_memory_withdrawal".to_string(),
            Self::Write => "write".to_string(),
            Self::ConversationCompaction => "conversation_compaction".to_string(),
            Self::CreateConversation => "create_conversation".to_string(),
            Self::UpdateConversationMeta => "update_conversation_meta".to_string(),
            Self::BeginTurn => "begin_turn".to_string(),
            Self::AppendTurnItems => "append_turn_items".to_string(),
            Self::FinishTurn => "finish_turn".to_string(),
            Self::RecordWorkMilestone => "record_work_milestone".to_string(),
            Self::LongTermControl { operation } => {
                format!("long_term_control:{}", operation.as_str())
            }
            Self::SoulEvidence => "soul_evidence".to_string(),
            Self::SoulProvision => "soul_provision".to_string(),
            Self::SoulRevision => "soul_revision".to_string(),
            Self::SoulArchive => "soul_archive".to_string(),
            Self::SoulRestore => "soul_restore".to_string(),
            Self::SoulReset => "soul_reset".to_string(),
            Self::SoulReseed => "soul_reseed".to_string(),
            Self::SoulDelete => "soul_delete".to_string(),
            Self::RelationshipControl => "relationship_control".to_string(),
            Self::ProceduralLearning => "procedural_learning".to_string(),
            Self::ProceduralLifecycle => "procedural_lifecycle".to_string(),
            Self::ProceduralProducerControl => "procedural_producer_control".to_string(),
            Self::GovernanceCredentialRecovery => "governance_credential_recovery".to_string(),
            Self::GovernanceProviderPermissionRecovery => {
                "governance_provider_permission_recovery".to_string()
            }
        }
    }

    pub fn from_canonical_key(key: &str) -> Option<Self> {
        if let Some(op_label) = key.strip_prefix("long_term_control:") {
            if op_label.is_empty() || op_label != op_label.trim() {
                return None;
            }
            return LongTermControlOperation::from_label(op_label)
                .map(|operation| Self::LongTermControl { operation });
        }
        match key {
            "retired_subject_residue_erase" => Some(Self::RetiredSubjectResidueErase),
            "runtime_skill_erase" => Some(Self::RuntimeSkillErase),
            "continuity_capsule_erase" => Some(Self::ContinuityCapsuleErase),
            "visual_memory_withdrawal" => Some(Self::VisualMemoryWithdrawal),
            "write" => Some(Self::Write),
            "conversation_compaction" => Some(Self::ConversationCompaction),
            "create_conversation" => Some(Self::CreateConversation),
            "update_conversation_meta" => Some(Self::UpdateConversationMeta),
            "begin_turn" => Some(Self::BeginTurn),
            "append_turn_items" => Some(Self::AppendTurnItems),
            "finish_turn" => Some(Self::FinishTurn),
            "record_work_milestone" => Some(Self::RecordWorkMilestone),
            "soul_evidence" => Some(Self::SoulEvidence),
            "soul_provision" => Some(Self::SoulProvision),
            "soul_revision" => Some(Self::SoulRevision),
            "soul_archive" => Some(Self::SoulArchive),
            "soul_restore" => Some(Self::SoulRestore),
            "soul_reset" => Some(Self::SoulReset),
            "soul_reseed" => Some(Self::SoulReseed),
            "soul_delete" => Some(Self::SoulDelete),
            "relationship_control" => Some(Self::RelationshipControl),
            "procedural_learning" => Some(Self::ProceduralLearning),
            "procedural_lifecycle" => Some(Self::ProceduralLifecycle),
            "procedural_producer_control" => Some(Self::ProceduralProducerControl),
            "governance_credential_recovery" => Some(Self::GovernanceCredentialRecovery),
            "governance_provider_permission_recovery" => {
                Some(Self::GovernanceProviderPermissionRecovery)
            }
            _ => None,
        }
    }

    pub const fn is_protected_owner(self) -> bool {
        matches!(
            self,
            Self::ContinuityCapsuleErase
                | Self::RuntimeSkillErase
                | Self::RetiredSubjectResidueErase
                | Self::VisualMemoryWithdrawal
                | Self::ConversationCompaction
                | Self::SoulEvidence
                | Self::SoulProvision
                | Self::SoulRevision
                | Self::SoulArchive
                | Self::SoulRestore
                | Self::SoulReset
                | Self::SoulReseed
                | Self::SoulDelete
                | Self::RelationshipControl
                | Self::ProceduralLearning
                | Self::ProceduralLifecycle
                | Self::ProceduralProducerControl
                | Self::GovernanceCredentialRecovery
                | Self::GovernanceProviderPermissionRecovery
        )
    }

    pub const fn is_private_archive_only(self) -> bool {
        matches!(
            self,
            Self::CreateConversation
                | Self::UpdateConversationMeta
                | Self::BeginTurn
                | Self::AppendTurnItems
                | Self::FinishTurn
                | Self::RecordWorkMilestone
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMutationEffect {
    Changed,
    Noop,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResidueSelection {
    pub evidence: bool,
    pub runtime_skills: bool,
    pub continuity_capsules: bool,
    pub working_continuity: bool,
    /// Includes every protected layer, including private garden.
    pub soul: bool,
}

impl ResidueSelection {
    fn includes(&self, n: &ResidueCounts) -> bool {
        (self.evidence || n.evidence == 0)
            && (self.runtime_skills || n.runtime_skills == 0)
            && (self.continuity_capsules || n.continuity_capsules == 0)
            && (self.working_continuity || n.working_continuity == 0)
            && (self.soul || (n.souls == 0 && n.soul_layers == 0 && n.private_garden_docs == 0))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidueCounts {
    pub evidence: u64,
    pub runtime_skills: u64,
    pub continuity_capsules: u64,
    pub working_continuity: u64,
    // One lifecycle owner including all its private layers and history.
    pub souls: u64,
    pub soul_layers: u64,
    pub private_garden_docs: u64,
}
impl ResidueCounts {
    pub fn total(&self) -> Option<u64> {
        [
            self.evidence,
            self.runtime_skills,
            self.continuity_capsules,
            self.working_continuity,
            self.souls,
        ]
        .into_iter()
        .try_fold(0u64, u64::checked_add)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMutationReplayDecision {
    Replay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum MemoryMutationBusinessResult {
    Erasure {
        planes: ResidueSelection,
        erased: ResidueCounts,
        remaining: ResidueCounts,
        soul_result_digest: Option<String>,
    },
    VisualWithdrawal {
        owner_effect_digest: String,
        deleted: bool,
        redacted_turns: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMutationReceipt {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub business_result: Option<MemoryMutationBusinessResult>,
    pub schema_version: u32,
    pub identity: MemoryMutationOperationIdentity,
    pub intent_digest: String,
    pub effect_plan_digest: String,
    pub transaction_id: String,
    pub effect: MemoryMutationEffect,
    pub changed_count: u64,
    pub audit_record_id: String,
    pub committed_at_unix_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMutationAuditRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub business_result_digest: Option<String>,
    pub schema_version: u32,
    pub audit_record_id: String,
    pub identity: MemoryMutationOperationIdentity,
    pub intent_digest: String,
    pub effect_plan_digest: String,
    pub transaction_id: String,
    pub effect: MemoryMutationEffect,
    pub changed_count: u64,
    pub actor_subject_id: String,
    pub committed_at_unix_secs: u64,
}

impl MemoryMutationAuditRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        identity: MemoryMutationOperationIdentity,
        intent_digest: impl Into<String>,
        effect_plan_digest: impl Into<String>,
        transaction_id: impl Into<String>,
        effect: MemoryMutationEffect,
        changed_count: usize,
        actor_subject_id: impl Into<String>,
        committed_at_unix_secs: u64,
    ) -> Result<Self> {
        let changed_count = u64::try_from(changed_count).map_err(|_| {
            Error::invalid_input(
                "memory_mutation_audit_record",
                "changed_count exceeds the durable receipt width",
            )
        })?;
        let record = Self {
            business_result_digest: None,
            schema_version: MEMORY_MUTATION_RECEIPT_SCHEMA_VERSION,
            audit_record_id: identity.storage_key(),
            identity,
            intent_digest: intent_digest.into(),
            effect_plan_digest: effect_plan_digest.into(),
            transaction_id: transaction_id.into(),
            effect,
            changed_count,
            actor_subject_id: actor_subject_id.into(),
            committed_at_unix_secs,
        };
        record.validate_contract()?;
        Ok(record)
    }

    pub fn validate_contract(&self) -> Result<()> {
        let receipt = MemoryMutationReceipt {
            business_result: None,
            schema_version: self.schema_version,
            identity: self.identity.clone(),
            intent_digest: self.intent_digest.clone(),
            effect_plan_digest: self.effect_plan_digest.clone(),
            transaction_id: self.transaction_id.clone(),
            effect: self.effect,
            changed_count: self.changed_count,
            audit_record_id: self.audit_record_id.clone(),
            committed_at_unix_secs: self.committed_at_unix_secs,
        };
        receipt.validate_contract()?;
        validate_component(&self.actor_subject_id, "actor_subject_id")?;
        if self.audit_record_id != self.identity.storage_key() {
            return Err(Error::invalid_input(
                "memory_mutation_audit_record",
                "audit_record_id must match the canonical operation storage key",
            ));
        }
        if self.actor_subject_id != self.identity.actor_subject_id {
            return Err(Error::invalid_input(
                "memory_mutation_audit_record",
                "audit actor must match the operation identity actor",
            ));
        }
        Ok(())
    }
}

impl MemoryMutationReceipt {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        identity: MemoryMutationOperationIdentity,
        intent_digest: impl Into<String>,
        effect_plan_digest: impl Into<String>,
        transaction_id: impl Into<String>,
        effect: MemoryMutationEffect,
        changed_count: usize,
        committed_at_unix_secs: u64,
    ) -> Result<Self> {
        let changed_count = u64::try_from(changed_count).map_err(|_| {
            Error::invalid_input(
                "memory_mutation_receipt",
                "changed_count exceeds the durable receipt width",
            )
        })?;
        let receipt = Self {
            business_result: None,
            schema_version: MEMORY_MUTATION_RECEIPT_SCHEMA_VERSION,
            audit_record_id: identity.storage_key(),
            identity,
            intent_digest: intent_digest.into(),
            effect_plan_digest: effect_plan_digest.into(),
            transaction_id: transaction_id.into(),
            effect,
            changed_count,
            committed_at_unix_secs,
        };
        receipt.validate_contract()?;
        Ok(receipt)
    }

    pub fn classify_replay(
        &self,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<MemoryMutationReplayDecision> {
        self.validate_contract()?;
        identity.validate_contract()?;
        validate_sha256_digest(intent_digest, "intent_digest")?;
        if &self.identity != identity || self.intent_digest != intent_digest {
            return Err(Error::conflict(
                "memory_mutation_receipt_replay",
                "operation identity is already committed for a different mutation intent",
            ));
        }
        Ok(MemoryMutationReplayDecision::Replay)
    }

    pub fn validate_contract(&self) -> Result<()> {
        if self.schema_version != MEMORY_MUTATION_RECEIPT_SCHEMA_VERSION {
            return Err(Error::invalid_input(
                "memory_mutation_receipt",
                "unsupported mutation receipt schema version",
            ));
        }
        self.identity.validate_contract()?;
        validate_sha256_digest(&self.intent_digest, "intent_digest")?;
        validate_sha256_digest(&self.effect_plan_digest, "effect_plan_digest")?;
        validate_sha256_digest(&self.transaction_id, "transaction_id")?;
        if self.audit_record_id != self.identity.storage_key() {
            return Err(Error::invalid_input(
                "memory_mutation_receipt",
                "audit_record_id must match the canonical operation storage key",
            ));
        }
        if self.committed_at_unix_secs == 0 {
            return Err(Error::invalid_input(
                "memory_mutation_receipt",
                "committed_at_unix_secs must be greater than zero",
            ));
        }
        match (self.effect, self.changed_count) {
            (MemoryMutationEffect::Changed, 0) | (MemoryMutationEffect::Noop, 1..) => {
                Err(Error::invalid_input(
                    "memory_mutation_receipt",
                    "mutation effect and changed_count disagree",
                ))
            }
            _ => Ok(()),
        }
    }

    /// Stored under the receipt key. Bind the public result to the independent
    /// audit row, including the exact operation, effect plan and transaction.
    pub fn business_result_digest(&self) -> Result<Option<String>> {
        match (self.identity.operation_kind(), &self.business_result) {
            (
                MemoryMutationOperationKind::VisualMemoryWithdrawal,
                Some(MemoryMutationBusinessResult::VisualWithdrawal {
                    deleted: true,
                    owner_effect_digest,
                    ..
                }),
            ) if self.changed_count == 1 && self.effect == MemoryMutationEffect::Changed => {
                validate_sha256_digest(owner_effect_digest, "owner_effect_digest")?;
            }
            (
                MemoryMutationOperationKind::RetiredSubjectResidueErase
                | MemoryMutationOperationKind::RuntimeSkillErase
                | MemoryMutationOperationKind::ContinuityCapsuleErase,
                Some(MemoryMutationBusinessResult::Erasure {
                    planes,
                    erased,
                    remaining,
                    soul_result_digest,
                }),
            ) if *planes != ResidueSelection::default()
                && planes.includes(erased)
                && planes.includes(remaining)
                && erased.total() == Some(self.changed_count)
                && erased.private_garden_docs <= erased.soul_layers
                && remaining.private_garden_docs <= remaining.soul_layers
                && remaining.total().is_some()
                && erased.souls == u64::from(soul_result_digest.is_some()) =>
            {
                if let Some(digest) = soul_result_digest {
                    validate_sha256_digest(digest, "soul_result_digest")?;
                }
            }
            (
                MemoryMutationOperationKind::RetiredSubjectResidueErase
                | MemoryMutationOperationKind::RuntimeSkillErase
                | MemoryMutationOperationKind::ContinuityCapsuleErase
                | MemoryMutationOperationKind::VisualMemoryWithdrawal,
                _,
            )
            | (_, Some(_)) => {
                return Err(Error::config_code(
                    "memory_write_transaction_repair_required",
                    "mutation_business_result_mismatch",
                ));
            }
            (_, None) => return Ok(None),
        }
        let bytes = crate::compact_runtime::json::to_vec(&(
            &self.audit_record_id,
            &self.intent_digest,
            &self.effect_plan_digest,
            &self.transaction_id,
            &self.business_result,
        ))
        .map_err(|error| Error::config("memory_mutation_business_result", error.to_string()))?;
        Ok(Some(domain_separated_sha256(
            "memory_mutation_business_result_v1",
            &[&bytes],
        )))
    }

    /// Verifies that a durable mutation receipt and its authoritative audit
    /// record are both contract-valid and bound to the exact same operation.
    pub fn validate_pair_with_audit(&self, audit: &MemoryMutationAuditRecord) -> Result<()> {
        self.validate_contract()?;
        audit.validate_contract()?;
        if audit.business_result_digest != self.business_result_digest()?
            || audit.audit_record_id != self.audit_record_id
            || audit.identity != self.identity
            || audit.intent_digest != self.intent_digest
            || audit.effect_plan_digest != self.effect_plan_digest
            || audit.transaction_id != self.transaction_id
            || audit.effect != self.effect
            || audit.changed_count != self.changed_count
            || audit.committed_at_unix_secs != self.committed_at_unix_secs
        {
            return Err(Error::invalid_input(
                "memory_mutation_operation_closure",
                "mutation receipt and authoritative audit are not an exact operation binding",
            ));
        }
        Ok(())
    }
}

fn validate_component(value: &str, field: &'static str) -> Result<()> {
    if value.is_empty()
        || value != value.trim()
        || value.len() > MAX_OPERATION_COMPONENT_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(Error::invalid_input(
            "memory_mutation_operation_identity",
            format!("{field} must be a non-empty canonical component"),
        ));
    }
    Ok(())
}

fn validate_sha256_digest(value: &str, field: &'static str) -> Result<()> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(Error::invalid_input(
            "memory_mutation_receipt",
            format!("{field} must be a canonical sha256 digest"),
        ));
    };
    if hex.len() != 64
        || !hex
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return Err(Error::invalid_input(
            "memory_mutation_receipt",
            format!("{field} must be a canonical sha256 digest"),
        ));
    }
    Ok(())
}

fn domain_separated_sha256(domain: &str, fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain.len().to_be_bytes());
    hasher.update(domain.as_bytes());
    for field in fields {
        hasher.update(field.len().to_be_bytes());
        hasher.update(field);
    }
    format!("sha256:{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_operation_kind_canonical_key_roundtrips_and_classifies_all_27_variants() {
        let all_variants = [
            MemoryMutationOperationKind::RetiredSubjectResidueErase,
            MemoryMutationOperationKind::RuntimeSkillErase,
            MemoryMutationOperationKind::ContinuityCapsuleErase,
            MemoryMutationOperationKind::VisualMemoryWithdrawal,
            MemoryMutationOperationKind::Write,
            MemoryMutationOperationKind::ConversationCompaction,
            MemoryMutationOperationKind::CreateConversation,
            MemoryMutationOperationKind::UpdateConversationMeta,
            MemoryMutationOperationKind::BeginTurn,
            MemoryMutationOperationKind::AppendTurnItems,
            MemoryMutationOperationKind::FinishTurn,
            MemoryMutationOperationKind::RecordWorkMilestone,
            MemoryMutationOperationKind::LongTermControl {
                operation: LongTermControlOperation::Correct,
            },
            MemoryMutationOperationKind::SoulEvidence,
            MemoryMutationOperationKind::SoulProvision,
            MemoryMutationOperationKind::SoulRevision,
            MemoryMutationOperationKind::SoulArchive,
            MemoryMutationOperationKind::SoulRestore,
            MemoryMutationOperationKind::SoulReset,
            MemoryMutationOperationKind::SoulReseed,
            MemoryMutationOperationKind::SoulDelete,
            MemoryMutationOperationKind::RelationshipControl,
            MemoryMutationOperationKind::ProceduralLearning,
            MemoryMutationOperationKind::ProceduralLifecycle,
            MemoryMutationOperationKind::ProceduralProducerControl,
            MemoryMutationOperationKind::GovernanceCredentialRecovery,
            MemoryMutationOperationKind::GovernanceProviderPermissionRecovery,
        ];
        assert_eq!(all_variants.len(), 27);
        let mut protected_count = 0usize;
        let mut private_archive_count = 0usize;
        for kind in all_variants {
            let key = kind.canonical_key();
            assert_eq!(
                MemoryMutationOperationKind::from_canonical_key(&key),
                Some(kind)
            );
            if kind.is_protected_owner() {
                protected_count += 1;
                assert!(!kind.is_private_archive_only());
            }
            if kind.is_private_archive_only() {
                private_archive_count += 1;
            }
        }
        assert_eq!(protected_count, 19);
        assert_eq!(private_archive_count, 6);
        for op in [
            LongTermControlOperation::Refresh,
            LongTermControlOperation::Correct,
            LongTermControlOperation::Supersede,
            LongTermControlOperation::Invalidate,
            LongTermControlOperation::Delete,
            LongTermControlOperation::ForgetByQuery,
            LongTermControlOperation::MarkStale,
            LongTermControlOperation::ChangeScope,
            LongTermControlOperation::ChangePrivacy,
            LongTermControlOperation::PolicySuppress,
            LongTermControlOperation::PolicyPause,
            LongTermControlOperation::PolicyResume,
            LongTermControlOperation::PolicyRemoveSuppression,
        ] {
            let kind = MemoryMutationOperationKind::LongTermControl { operation: op };
            assert_eq!(
                MemoryMutationOperationKind::from_canonical_key(&kind.canonical_key()),
                Some(kind)
            );
        }
        assert_eq!(MemoryMutationOperationKind::from_canonical_key(""), None);
        assert_eq!(
            MemoryMutationOperationKind::from_canonical_key("long_term_control: refresh"),
            None
        );
        assert_eq!(
            MemoryMutationOperationKind::from_canonical_key("unknown_kind"),
            None
        );
    }
}
