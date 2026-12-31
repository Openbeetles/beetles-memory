//! ESP compact relationship source control, authority checks, and durable `NS_MOR` receipts.
//!
//! Every stage helper is `#[inline(never)]` with boxed state/reports to stay well
//! inside the Xtensa ESP32-S3 2,048 B single-frame and 6,144 B call-chain stack budgets.

use bm_core::memory::{
    plan_relationship_source_control, validate_relationship_source_post_image,
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, RelationshipSourceConstitutionV1, RelationshipSourceControlAuthorityV1,
    RelationshipSourceControlErrorKeyV1, RelationshipSourceControlIntentV1,
    RelationshipSourceControlOutcomeV1, RelationshipSourceControlReportV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceReadRequestV1,
    RelationshipSourceReadSelectorV1, RelationshipSourceScopeManifestV1, SubjectKind,
    SubjectLifecycleState,
};
use serde::{Deserialize, Serialize};

use crate::ops::{
    RelationshipSourceReadReportV1, RelationshipSourceSdkError, RelationshipSourceSdkOperation,
    RelationshipSourceSdkResult, SoulGovernanceSdkErrorDisposition,
};

use super::soul_ops::{bare_hex_sha256, NS_REL_SRC};
use super::store::CompactEspStore;
use super::MemoryRuntime;

pub(super) const NS_REL_OP: &str = "rel_op";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRelationshipSourceRoot {
    source: RelationshipSourceConstitutionV1,
    manifest: RelationshipSourceScopeManifestV1,
}

fn rel_sdk_err(
    operation: RelationshipSourceSdkOperation,
    key: RelationshipSourceControlErrorKeyV1,
    disposition: SoulGovernanceSdkErrorDisposition,
) -> RelationshipSourceSdkError {
    RelationshipSourceSdkError {
        operation,
        key,
        disposition,
    }
}

fn rel_src_key(space: &str, subject: &str, rel_id: &str) -> String {
    format!(
        "rs:{}",
        &bare_hex_sha256(
            "rel_src",
            &[space.as_bytes(), subject.as_bytes(), rel_id.as_bytes()]
        )[..24]
    )
}

impl MemoryRuntime {
    #[inline(never)]
    fn relationship_policy_capability_digest(&self, actor_subject_id: &str) -> String {
        bare_hex_sha256(
            "relationship_source_policy_capability_v1",
            &[
                self.config.memory_space_id.as_bytes(),
                self.config.scoped_runtime.mounted_subject_id.as_bytes(),
                actor_subject_id.as_bytes(),
            ],
        )
    }

    #[inline(never)]
    fn verify_relationship_membership(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
        counterparties: &[String],
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<()> {
        let registry = &self.config.subject_registry;
        let graph = &self.config.subject_relationship_graph;
        if !registry.validate_contract().accepted
            || !graph.validate_against_registry(registry).accepted
        {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let Some(mounted) = registry.subject(mounted_subject_id) else {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        if mounted.kind != SubjectKind::AgentPersona
            || mounted.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        for counterparty in counterparties {
            let Some(subject) = registry.subject(counterparty) else {
                return Err(rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            };
            let has_edge = graph.edges.iter().any(|edge| {
                edge.relationship_id.as_deref() == Some(relationship_id)
                    && ((edge.from_subject_id == mounted_subject_id
                        && edge.to_subject_id == *counterparty)
                        || (edge.to_subject_id == mounted_subject_id
                            && edge.from_subject_id == *counterparty))
            });
            if subject.lifecycle_state != SubjectLifecycleState::Active || !has_edge {
                return Err(rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                ));
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn admit_relationship_source_authority(
        &self,
        intent: &RelationshipSourceControlIntentV1,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<()> {
        if intent.memory_space_id != self.config.memory_space_id
            || intent.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        self.verify_relationship_membership(
            &intent.mounted_subject_id,
            &intent.relationship_id,
            &intent.counterparty_subject_ids,
            op,
        )?;
        let actor_id = intent.authority.actor_subject_id();
        let Some(actor) = self.config.subject_registry.subject(actor_id) else {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        let allowed = match &intent.authority {
            RelationshipSourceControlAuthorityV1::HumanUser { .. } => {
                actor.kind == SubjectKind::HumanUser
                    && actor.lifecycle_state == SubjectLifecycleState::Active
                    && intent
                        .counterparty_subject_ids
                        .iter()
                        .any(|s| s == actor_id)
            }
            RelationshipSourceControlAuthorityV1::MountedAgentPersona {
                self_governance_capability_digest,
                ..
            } => {
                actor.kind == SubjectKind::AgentPersona
                    && actor.lifecycle_state == SubjectLifecycleState::Active
                    && actor_id == intent.mounted_subject_id
                    && self_governance_capability_digest
                        == &self.self_governance_capability_digest()
            }
            RelationshipSourceControlAuthorityV1::SystemGovernor {
                policy_capability_digest,
                ..
            } => {
                self.governs_mounted_subject(actor_id, &intent.mounted_subject_id)
                    && policy_capability_digest
                        == &self.relationship_policy_capability_digest(actor_id)
            }
        };
        if !allowed {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        Ok(())
    }

    #[inline(never)]
    fn replay_relationship_source_mor(
        &self,
        mor_id: &MemoryMutationOperationIdentity,
        mor_intent_digest: &str,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<Option<Box<RelationshipSourceControlReportV1>>> {
        let Some(existing) = self.config.store.read_mor_receipt(mor_id).map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?
        else {
            return Ok(None);
        };
        if existing.intent_digest != mor_intent_digest {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::OperationConflict,
                SoulGovernanceSdkErrorDisposition::OperationConflict,
            ));
        }
        let mut stored = self
            .config
            .store
            .get_json_boxed::<RelationshipSourceControlReportV1>(NS_REL_OP, &mor_id.storage_key())
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
            .ok_or_else(|| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?;
        stored.outcome = RelationshipSourceControlOutcomeV1::Replayed;
        stored.replayed = true;
        stored.transaction_id = existing.transaction_id;
        stored.durable_receipt_ref = mor_id.storage_key();
        Ok(Some(stored))
    }

    #[inline(never)]
    fn validate_stored_relationship_root(
        stored: &StoredRelationshipSourceRoot,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<()> {
        validate_relationship_source_post_image(&stored.source, &stored.manifest).map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })
    }

    pub fn relationship_source_pristine_expected_state(
        &self,
        relationship_id: &str,
    ) -> RelationshipSourceSdkResult<RelationshipSourceExpectedStateV1> {
        self.shared_runtime_budget();
        let op = RelationshipSourceSdkOperation::Control;
        self.ensure_subject_authority().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        let rel = relationship_id.trim();
        if rel.is_empty() {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            ));
        }
        let key = rel_src_key(
            &self.config.memory_space_id,
            &self.config.scoped_runtime.mounted_subject_id,
            rel,
        );
        if let Some(stored) = self
            .config
            .store
            .get_json_boxed::<StoredRelationshipSourceRoot>(NS_REL_SRC, &key)
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
        {
            Self::validate_stored_relationship_root(&stored, op)?;
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        Ok(RelationshipSourceExpectedStateV1::PristineAbsent)
    }

    #[inline(never)]
    pub fn control_relationship_source(
        &self,
        intent: RelationshipSourceControlIntentV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceControlReportV1> {
        self.shared_runtime_budget();
        let op = RelationshipSourceSdkOperation::Control;
        self.ensure_subject_authority().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        if !matches!(
            &intent.authority,
            RelationshipSourceControlAuthorityV1::HumanUser { .. }
        ) {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        intent.validate_contract().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            )
        })?;
        self.admit_relationship_source_authority(&intent, op)?;
        let intent_digest = intent.intent_digest().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            )
        })?;
        let mor_intent_digest = format!("sha256:{intent_digest}");
        let mor_id = self
            .mounted_operation_identity(
                &intent.operation_id,
                &intent.mounted_subject_id,
                intent.authority.actor_subject_id(),
                MemoryMutationOperationKind::RelationshipControl,
            )
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                )
            })?;
        let _guard = self.config.store.transcript_guard().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        if let Some(replayed) =
            self.replay_relationship_source_mor(&mor_id, &mor_intent_digest, op)?
        {
            return Ok(*replayed);
        }
        self.commit_relationship_source_mutation(&intent, mor_id, &mor_intent_digest, op)
    }

    #[inline(never)]
    fn plan_relationship_source_boxed(
        &self,
        intent: &RelationshipSourceControlIntentV1,
        key: &str,
        now: u64,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<Box<bm_core::memory::RelationshipSourceControlPlanV1>> {
        let prior = self
            .config
            .store
            .get_json_boxed::<StoredRelationshipSourceRoot>(NS_REL_SRC, key)
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        plan_relationship_source_control(
            intent,
            prior.as_ref().map(|p| &p.source),
            prior.as_ref().map(|p| &p.manifest),
            now,
        )
        .map(Box::new)
        .map_err(|e| {
            let disp = match e.key {
                RelationshipSourceControlErrorKeyV1::RevisionConflict => {
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
                }
                RelationshipSourceControlErrorKeyV1::AuthorityDenied => {
                    SoulGovernanceSdkErrorDisposition::AuthorityRejected
                }
                RelationshipSourceControlErrorKeyV1::TargetMismatch => {
                    SoulGovernanceSdkErrorDisposition::RegistryRejected
                }
                RelationshipSourceControlErrorKeyV1::RepairRequired => {
                    SoulGovernanceSdkErrorDisposition::RepairRequired
                }
                _ => SoulGovernanceSdkErrorDisposition::ContractRejected,
            };
            rel_sdk_err(op, e.key, disp)
        })
    }

    #[allow(clippy::type_complexity)]
    #[inline(never)]
    fn prepare_relationship_source_commit_boxed(
        &self,
        intent: &RelationshipSourceControlIntentV1,
        mor_id: MemoryMutationOperationIdentity,
        mor_intent_digest: &str,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<
        Box<(
            String,
            Vec<super::store::CompactMutation>,
            Box<RelationshipSourceControlReportV1>,
        )>,
    > {
        let key = rel_src_key(
            &intent.memory_space_id,
            &intent.mounted_subject_id,
            &intent.relationship_id,
        );
        let now = self.config.clock.now_secs().max(1);
        let plan = self.plan_relationship_source_boxed(intent, &key, now, op)?;
        let stored = Box::new(StoredRelationshipSourceRoot {
            source: plan.post_source.clone(),
            manifest: plan.post_manifest.clone(),
        });
        let rec =
            CompactEspStore::put_json_serialized(NS_REL_SRC, &key, &*stored).map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        drop(stored);
        let tx_id = format!("sha256:{}", &plan.intent_digest);
        let effect_digest = format!("sha256:{}", &plan.post_manifest.closure_digest);
        let receipt_key = mor_id.storage_key();
        let report = Box::new(RelationshipSourceControlReportV1 {
            outcome: RelationshipSourceControlOutcomeV1::Committed,
            action: plan.action,
            revision: plan.post_source.revision,
            state: plan.post_source.state,
            source_digest: plan.post_source.content_digest.clone(),
            manifest_digest: plan.post_manifest.closure_digest.clone(),
            intent_digest: plan.intent_digest.clone(),
            transaction_id: tx_id.clone(),
            durable_receipt_ref: receipt_key.clone(),
            replayed: false,
            safe_event_ref: format!("ev-rel-{}", plan.post_source.revision),
        });
        drop(plan);
        let receipt = Box::new(
            MemoryMutationReceipt::new(
                mor_id.clone(),
                mor_intent_digest,
                &effect_digest,
                &tx_id,
                MemoryMutationEffect::Changed,
                1,
                now,
            )
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
        );
        let mor_rec = CompactEspStore::build_mor_record(&mor_id, &receipt).map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
            )
        })?;
        drop(receipt);
        let op_rec = CompactEspStore::put_json_serialized(NS_REL_OP, &receipt_key, &*report)
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        Ok(Box::new((tx_id, vec![rec, mor_rec, op_rec], report)))
    }

    #[inline(never)]
    fn commit_relationship_source_mutation(
        &self,
        intent: &RelationshipSourceControlIntentV1,
        mor_id: MemoryMutationOperationIdentity,
        mor_intent_digest: &str,
        op: RelationshipSourceSdkOperation,
    ) -> RelationshipSourceSdkResult<RelationshipSourceControlReportV1> {
        let staged =
            self.prepare_relationship_source_commit_boxed(intent, mor_id, mor_intent_digest, op)?;
        let (tx_id, records, report) = *staged;
        self.config
            .store
            .commit_records(&tx_id, records, Vec::new())
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::CapacityExceeded,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        Ok(*report)
    }

    #[inline(never)]
    pub fn read_relationship_source(
        &self,
        request: RelationshipSourceReadRequestV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceReadReportV1> {
        self.shared_runtime_budget();
        let op = RelationshipSourceSdkOperation::Read;
        self.ensure_subject_authority().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )
        })?;
        request.validate_contract().map_err(|_| {
            rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            )
        })?;
        if request.memory_space_id != self.config.memory_space_id
            || request.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let key = rel_src_key(
            &request.memory_space_id,
            &request.mounted_subject_id,
            &request.relationship_id,
        );
        let stored: Box<StoredRelationshipSourceRoot> = self
            .config
            .store
            .get_json_boxed(NS_REL_SRC, &key)
            .map_err(|_| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
            .ok_or_else(|| {
                rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                )
            })?;
        if stored.source.memory_space_id != request.memory_space_id
            || stored.source.mounted_subject_id != request.mounted_subject_id
            || stored.source.relationship_id != request.relationship_id
            || stored.manifest.relationship_id != request.relationship_id
        {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        Self::validate_stored_relationship_root(&stored, op)?;
        self.verify_relationship_membership(
            &stored.source.mounted_subject_id,
            &stored.source.relationship_id,
            &stored.source.counterparty_subject_ids,
            op,
        )?;
        let actor_id = self.config.scoped_runtime.actor_subject_id.as_str();
        let actor_is_member = actor_id == stored.source.mounted_subject_id
            || stored
                .source
                .counterparty_subject_ids
                .iter()
                .any(|s| s == actor_id);
        let actor_is_governor =
            self.governs_mounted_subject(actor_id, &stored.source.mounted_subject_id);
        if !actor_is_member && !actor_is_governor {
            return Err(rel_sdk_err(
                op,
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        if let RelationshipSourceReadSelectorV1::Exact {
            revision,
            ref source_digest,
        } = request.selector
        {
            if stored.source.revision != revision || &stored.source.content_digest != source_digest
            {
                return Err(rel_sdk_err(
                    op,
                    RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
        }
        Ok(RelationshipSourceReadReportV1 {
            memory_space_id: stored.source.memory_space_id,
            relationship_id: stored.source.relationship_id,
            mounted_subject_id: stored.source.mounted_subject_id,
            counterparty_subject_ids: stored.source.counterparty_subject_ids,
            selected_revision: stored.source.revision,
            selected_state: stored.source.state,
            selected_source_digest: stored.source.content_digest,
            current_revision: stored.manifest.current_revision,
            current_state: Some(stored.source.state),
            current_source_digest: stored.manifest.current_digest,
            current_manifest_digest: stored.manifest.closure_digest,
            immutable_read_state_digest: format!(
                "sha256:{}",
                self.config.store.state_digest().map_err(|_| {
                    rel_sdk_err(
                        op,
                        RelationshipSourceControlErrorKeyV1::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?
            ),
        })
    }
}
