//! ESP compact Soul lifecycle mutations, physical Flash erasure, dual-subject
//! destructive authority checks, and real `NS_MOR` receipts.
//!
//! Every stage helper is `#[inline(never)]` with boxed state/reports to stay well
//! inside the Xtensa ESP32-S3 2,048 B single-frame and 6,144 B call-chain stack budgets.

use bm_core::memory::{
    compile_subject_soul_founding_core, subject_soul_lifecycle_intent_digest_v1,
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, SoulConstitutionalRootV1, SubjectKind, SubjectLifecycleState,
    SubjectRelationshipKind, SubjectSoulExpectedStateV1, SubjectSoulLifecycleActionV1,
    SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1, SubjectSoulOwnerV1,
    SubjectSoulRevisionOriginV1, SubjectSoulRevisionProvenanceV1, SubjectSoulSourceAuthorityV1,
    SubjectSoulTerminalActionV1, SubjectSoulTerminatedGenerationV1,
};

use crate::ops::{
    SoulGovernanceSdkErrorDisposition, SubjectSoulSdkOperation, SubjectSoulSdkResult,
};
use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind};

use super::soul_lineage::soul_subject_prefix;
use super::soul_ops::{
    bare_hex_sha256, soul_key_disposition, soul_sdk_err, CompactSoulConstitutionalStateV1,
    NS_PG_DOC, NS_SOUL_CONST, NS_SOUL_INWARD, NS_SOUL_REL,
};
use super::store::{CompactEspStore, CompactMutation};
use super::MemoryRuntime;

pub(super) const NS_SOUL_OP: &str = "soul_op";

impl MemoryRuntime {
    pub fn archive_subject_soul_self_governed(
        &self,
        operation_id: impl Into<String>,
        expected_state: SubjectSoulExpectedStateV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        self.shared_runtime_budget();
        self.mutate_subject_soul_inner(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: operation_id.into(),
            target_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            expected_state,
            authority: SubjectSoulLifecycleAuthorityV1::SelfGovernance {
                capability_digest: self.self_governance_capability_digest(),
            },
            action: SubjectSoulLifecycleActionV1::Archive,
        })
    }

    pub fn restore_subject_soul_self_governed(
        &self,
        operation_id: impl Into<String>,
        expected_state: SubjectSoulExpectedStateV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        self.shared_runtime_budget();
        self.mutate_subject_soul_inner(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: operation_id.into(),
            target_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            expected_state,
            authority: SubjectSoulLifecycleAuthorityV1::SelfGovernance {
                capability_digest: self.self_governance_capability_digest(),
            },
            action: SubjectSoulLifecycleActionV1::Restore,
        })
    }

    #[inline(never)]
    pub fn mutate_subject_soul(
        &self,
        request: SubjectSoulLifecycleMutationRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let mut request = request;
        self.bind_lifecycle_target(&mut request);
        self.shared_runtime_budget();
        if matches!(
            request.authority,
            SubjectSoulLifecycleAuthorityV1::SelfGovernance { .. }
        ) {
            return Err(soul_sdk_err(
                Self::op_for_soul_action(&request.action),
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        self.mutate_subject_soul_inner(request)
    }

    fn op_for_soul_action(action: &SubjectSoulLifecycleActionV1) -> SubjectSoulSdkOperation {
        match action {
            SubjectSoulLifecycleActionV1::Archive => SubjectSoulSdkOperation::Archive,
            SubjectSoulLifecycleActionV1::Restore => SubjectSoulSdkOperation::Restore,
            SubjectSoulLifecycleActionV1::Reset { .. } => SubjectSoulSdkOperation::Reset,
            SubjectSoulLifecycleActionV1::Reseed { .. } => SubjectSoulSdkOperation::Reseed,
            SubjectSoulLifecycleActionV1::Delete { .. } => SubjectSoulSdkOperation::Delete,
        }
    }

    #[inline(never)]
    pub(super) fn governs_mounted_subject(
        &self,
        actor_subject_id: &str,
        target_subject_id: &str,
    ) -> bool {
        self.config
            .subject_registry
            .subject(actor_subject_id)
            .is_some_and(|subject| {
                subject.kind == SubjectKind::SystemGovernor
                    && subject.lifecycle_state == SubjectLifecycleState::Active
            })
            && self
                .config
                .subject_relationship_graph
                .edges
                .iter()
                .any(|edge| {
                    edge.kind == SubjectRelationshipKind::Governs
                        && edge.from_subject_id == actor_subject_id
                        && edge.to_subject_id == target_subject_id
                })
    }

    #[inline(never)]
    fn admit_soul_lifecycle_authority(
        &self,
        owner: &SubjectSoulOwnerV1,
        request: &SubjectSoulLifecycleMutationRequestV1,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<(String, MemoryMutationOperationKind)> {
        let graph = &self.config.subject_relationship_graph;
        if !self.config.subject_registry.validate_contract().accepted
            || !graph
                .validate_against_registry(&self.config.subject_registry)
                .accepted
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let target = owner.subject_id.as_str();
        match (&request.action, &request.authority) {
            (
                SubjectSoulLifecycleActionV1::Archive,
                SubjectSoulLifecycleAuthorityV1::SelfGovernance { capability_digest },
            ) if capability_digest == &self.self_governance_capability_digest() => Ok((
                owner.subject_id.clone(),
                MemoryMutationOperationKind::SoulArchive,
            )),
            (
                SubjectSoulLifecycleActionV1::Restore,
                SubjectSoulLifecycleAuthorityV1::SelfGovernance { capability_digest },
            ) if capability_digest == &self.self_governance_capability_digest() => Ok((
                owner.subject_id.clone(),
                MemoryMutationOperationKind::SoulRestore,
            )),
            (
                SubjectSoulLifecycleActionV1::Archive,
                SubjectSoulLifecycleAuthorityV1::Maintenance {
                    system_actor_subject_id,
                },
            ) if self.governs_mounted_subject(system_actor_subject_id, target) => Ok((
                system_actor_subject_id.clone(),
                MemoryMutationOperationKind::SoulArchive,
            )),
            (
                SubjectSoulLifecycleActionV1::Restore,
                SubjectSoulLifecycleAuthorityV1::Maintenance {
                    system_actor_subject_id,
                },
            ) if self.governs_mounted_subject(system_actor_subject_id, target) => Ok((
                system_actor_subject_id.clone(),
                MemoryMutationOperationKind::SoulRestore,
            )),
            (
                SubjectSoulLifecycleActionV1::Reset { .. }
                | SubjectSoulLifecycleActionV1::Reseed { .. }
                | SubjectSoulLifecycleActionV1::Delete { .. },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    system_actor_subject_id,
                    human_confirmation,
                },
            ) if self.governs_mounted_subject(system_actor_subject_id, target) => {
                let human_active = self
                    .config
                    .subject_registry
                    .subject(&human_confirmation.human_subject_id)
                    .is_some_and(|s| {
                        s.kind == SubjectKind::HumanUser
                            && s.lifecycle_state == SubjectLifecycleState::Active
                    });
                let human_related = graph.edges.iter().any(|edge| {
                    (edge.from_subject_id == human_confirmation.human_subject_id
                        && edge.to_subject_id == target)
                        || (edge.to_subject_id == human_confirmation.human_subject_id
                            && edge.from_subject_id == target)
                });
                if !human_active || !human_related {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::AuthorityDenied,
                        SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                    ));
                }
                let kind = match request.action {
                    SubjectSoulLifecycleActionV1::Reset { .. } => {
                        MemoryMutationOperationKind::SoulReset
                    }
                    SubjectSoulLifecycleActionV1::Reseed { .. } => {
                        MemoryMutationOperationKind::SoulReseed
                    }
                    SubjectSoulLifecycleActionV1::Delete { .. } => {
                        MemoryMutationOperationKind::SoulDelete
                    }
                    _ => unreachable!("matched destructive action"),
                };
                Ok((system_actor_subject_id.clone(), kind))
            }
            _ => Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )),
        }
    }

    #[inline(never)]
    fn replay_soul_lifecycle_mor(
        &self,
        mor_id: &MemoryMutationOperationIdentity,
        mor_intent_digest: &str,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<Option<Box<SubjectSoulMutationReportV1>>> {
        let Some(existing) = self.config.store.read_mor_receipt(mor_id).map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?
        else {
            return Ok(None);
        };
        if existing.intent_digest != mor_intent_digest {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::OperationConflict,
                SoulGovernanceSdkErrorDisposition::OperationConflict,
            ));
        }
        let mut stored = self
            .config
            .store
            .get_json_boxed::<SubjectSoulMutationReportV1>(NS_SOUL_OP, &mor_id.storage_key())
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
            .ok_or_else(|| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?;
        stored.outcome = SubjectSoulMutationOutcomeV1::Replayed;
        stored.replayed = true;
        stored.transaction_id = Some(existing.transaction_id);
        stored.durable_receipt_ref = Some(mor_id.storage_key());
        Ok(Some(stored))
    }

    #[inline(never)]
    fn apply_soul_lifecycle_action(
        st: &mut CompactSoulConstitutionalStateV1,
        request: &SubjectSoulLifecycleMutationRequestV1,
        intent_hex: &str,
        now: u64,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<bool> {
        if st.state == SubjectSoulLifecycleStateV1::Deleted {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::Deleted,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        match &request.action {
            SubjectSoulLifecycleActionV1::Archive => {
                if st.state != SubjectSoulLifecycleStateV1::Active {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::Archived,
                        SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                    ));
                }
                st.state = SubjectSoulLifecycleStateV1::Archived;
                Ok(false)
            }
            SubjectSoulLifecycleActionV1::Restore => {
                if st.state != SubjectSoulLifecycleStateV1::Archived {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::GenerationConflict,
                        SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                    ));
                }
                st.state = SubjectSoulLifecycleStateV1::Active;
                Ok(false)
            }
            SubjectSoulLifecycleActionV1::Reset { .. } => {
                let old_gen = st.generation;
                let next_gen = old_gen + 1;
                st.terminated_generations
                    .push(SubjectSoulTerminatedGenerationV1 {
                        generation: old_gen,
                        terminal_revision: st.revision,
                        terminal_material_digest: st.material_digest.take(),
                        terminal_action: SubjectSoulTerminalActionV1::Reset,
                        tombstone_digest: bare_hex_sha256("soul_tomb", &[intent_hex.as_bytes()]),
                        terminated_at: now,
                        current_generation: next_gen,
                        current_state: SubjectSoulLifecycleStateV1::Unseeded,
                    });
                for item in &mut st.terminated_generations {
                    item.current_generation = next_gen;
                    item.current_state = SubjectSoulLifecycleStateV1::Unseeded;
                }
                st.generation = next_gen;
                st.state = SubjectSoulLifecycleStateV1::Unseeded;
                st.revision = None;
                st.origin = None;
                st.provenance = None;
                st.root = SoulConstitutionalRootV1::default();
                Ok(true)
            }
            SubjectSoulLifecycleActionV1::Delete { .. } => {
                let cur_gen = st.generation;
                st.terminated_generations
                    .push(SubjectSoulTerminatedGenerationV1 {
                        generation: cur_gen,
                        terminal_revision: st.revision,
                        terminal_material_digest: st.material_digest.take(),
                        terminal_action: SubjectSoulTerminalActionV1::Delete,
                        tombstone_digest: bare_hex_sha256("soul_tomb", &[intent_hex.as_bytes()]),
                        terminated_at: now,
                        current_generation: cur_gen,
                        current_state: SubjectSoulLifecycleStateV1::Deleted,
                    });
                for item in &mut st.terminated_generations {
                    item.current_generation = cur_gen;
                    item.current_state = SubjectSoulLifecycleStateV1::Deleted;
                }
                st.state = SubjectSoulLifecycleStateV1::Deleted;
                st.revision = None;
                st.origin = None;
                st.provenance = None;
                st.root = SoulConstitutionalRootV1::default();
                Ok(true)
            }
            SubjectSoulLifecycleActionV1::Reseed {
                charter,
                source_asserted_at,
                ..
            } => {
                let SubjectSoulLifecycleAuthorityV1::Destructive {
                    human_confirmation, ..
                } = &request.authority
                else {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::AuthorityDenied,
                        SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                    ));
                };
                let provenance = SubjectSoulRevisionProvenanceV1 {
                    origin: SubjectSoulRevisionOriginV1::HumanFoundingCharter,
                    source_authority: SubjectSoulSourceAuthorityV1::ActiveHumanUser,
                    source_subject_id: human_confirmation.human_subject_id.clone(),
                    source_asserted_at: *source_asserted_at,
                    recorded_at: now,
                    operation_ref: Some(request.operation_id.clone()),
                    proposal_ref: None,
                    source_refs: Vec::new(),
                };
                provenance
                    .validate_contract()
                    .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
                let core = Box::new(
                    compile_subject_soul_founding_core(charter, now)
                        .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?,
                );
                let old_gen = st.generation;
                let next_gen = old_gen + 1;
                st.terminated_generations
                    .push(SubjectSoulTerminatedGenerationV1 {
                        generation: old_gen,
                        terminal_revision: st.revision,
                        terminal_material_digest: st.material_digest.take(),
                        terminal_action: SubjectSoulTerminalActionV1::Reseed,
                        tombstone_digest: bare_hex_sha256("soul_tomb", &[intent_hex.as_bytes()]),
                        terminated_at: now,
                        current_generation: next_gen,
                        current_state: SubjectSoulLifecycleStateV1::Active,
                    });
                for item in &mut st.terminated_generations {
                    item.current_generation = next_gen;
                    item.current_state = SubjectSoulLifecycleStateV1::Active;
                }
                let core_bytes = bm_core::compact_runtime::json::to_vec(&*core).unwrap_or_default();
                let mat =
                    bare_hex_sha256("soul_material_v1", &[&core_bytes, intent_hex.as_bytes()]);
                st.generation = next_gen;
                st.state = SubjectSoulLifecycleStateV1::Active;
                st.revision = Some(1);
                st.origin = Some(SubjectSoulRevisionOriginV1::HumanFoundingCharter);
                st.provenance = Some(provenance);
                st.material_digest = Some(mat);
                st.root = SoulConstitutionalRootV1 {
                    schema_version: bm_core::memory::SOUL_AGGREGATE_SCHEMA_VERSION,
                    self_authored_core: Some(core),
                    core_revision_ledger: Some(Box::default()),
                    autonomy_strategy: None,
                    world_sense: None,
                };
                Ok(true)
            }
        }
    }

    #[inline(never)]
    fn collect_subject_private_deletes(
        &self,
        owner: &SubjectSoulOwnerV1,
        records: &mut Vec<CompactMutation>,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<()> {
        let prefix = soul_subject_prefix(&owner.memory_space_id, &owner.subject_id);
        for ns in [NS_PG_DOC, NS_SOUL_REL, NS_SOUL_INWARD] {
            let keys = self
                .config
                .store
                .list_keys_prefix(ns, &prefix)
                .map_err(|_| {
                    soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
            for key in keys {
                records.push(CompactMutation::DeleteJson {
                    namespace: ns.into(),
                    key,
                });
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn mutate_subject_soul_inner(
        &self,
        request: SubjectSoulLifecycleMutationRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let op = Self::op_for_soul_action(&request.action);
        self.soul_ensure_authority(op)?;
        request
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        let owner = self.mounted_soul_owner(op)?;
        if request.target_subject_id != owner.subject_id {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::TargetNotMounted,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let (actor_id, op_kind) = self.admit_soul_lifecycle_authority(&owner, &request, op)?;
        let intent_hex = subject_soul_lifecycle_intent_digest_v1(&owner, &request)
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        let mor_intent_digest = format!("sha256:{intent_hex}");
        let mor_id = self
            .mounted_operation_identity(
                &request.operation_id,
                &owner.subject_id,
                &actor_id,
                op_kind,
            )
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                )
            })?;
        let _guard = self.config.store.transcript_guard().map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        if let Some(replayed) = self.replay_soul_lifecycle_mor(&mor_id, &mor_intent_digest, op)? {
            return Ok(*replayed);
        }
        let mut st = self
            .load_soul_const(&owner)
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
            .ok_or_else(|| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                )
            })?;
        let SubjectSoulExpectedStateV1::Exact {
            generation,
            revision,
            lifecycle_state,
            head_digest,
            manifest_digest,
        } = &request.expected_state
        else {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::GenerationConflict,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        };
        if st.generation != *generation
            || st.revision != *revision
            || st.state != *lifecycle_state
            || st.head_digest != *head_digest
            || st.manifest_digest != *manifest_digest
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::GenerationConflict,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        let now = self.config.clock.now_secs().max(1);
        let state_before = st.state;
        let purge_private =
            Self::apply_soul_lifecycle_action(&mut st, &request, &intent_hex, now, op)?;
        self.commit_soul_lifecycle_mutation(
            &owner,
            st,
            state_before,
            &intent_hex,
            &mor_intent_digest,
            mor_id,
            purge_private,
            now,
            op,
        )
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    #[inline(never)]
    fn prepare_soul_lifecycle_commit_boxed(
        &self,
        owner: &SubjectSoulOwnerV1,
        mut st: Box<CompactSoulConstitutionalStateV1>,
        state_before: SubjectSoulLifecycleStateV1,
        intent_hex: &str,
        mor_intent_digest: &str,
        mor_id: MemoryMutationOperationIdentity,
        purge_private: bool,
        now: u64,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<
        Box<(
            String,
            Vec<CompactMutation>,
            MemoryStoreEvent,
            Box<SubjectSoulMutationReportV1>,
        )>,
    > {
        st.updated_at = now;
        st.manifest_digest = bare_hex_sha256(
            "soul_manifest_v1",
            &[intent_hex.as_bytes(), &now.to_be_bytes()],
        );
        st.head_digest = bare_hex_sha256(
            "soul_head_v1",
            &[st.manifest_digest.as_bytes(), &st.generation.to_be_bytes()],
        );
        let tx_id = format!(
            "sha256:{}",
            bare_hex_sha256("soul_mut_tx", &[intent_hex.as_bytes()])
        );
        let key = Self::soul_const_key(owner);
        let rec =
            CompactEspStore::put_json_serialized(NS_SOUL_CONST, &key, &*st).map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        let mut records = vec![rec];
        if purge_private {
            self.collect_subject_private_deletes(owner, &mut records, op)?;
        }
        let changed_count = records.len();
        let ev_ref = format!("ev-soul-mut-{}", &intent_hex[..16]);
        let receipt_key = mor_id.storage_key();
        let report = Box::new(SubjectSoulMutationReportV1 {
            outcome: SubjectSoulMutationOutcomeV1::Committed,
            state_before,
            state_after: st.state,
            generation: st.generation,
            revision: st.revision,
            head_digest: Some(st.head_digest.clone()),
            transaction_id: Some(tx_id.clone()),
            durable_receipt_ref: Some(receipt_key.clone()),
            replayed: false,
            safe_event_ref: Some(ev_ref.clone()),
        });
        let effect_digest = format!("sha256:{}", st.head_digest);
        drop(st);
        let receipt = Box::new(
            MemoryMutationReceipt::new(
                mor_id.clone(),
                mor_intent_digest,
                &effect_digest,
                &tx_id,
                MemoryMutationEffect::Changed,
                changed_count,
                now,
            )
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
        );
        records.push(
            CompactEspStore::build_mor_record(&mor_id, &receipt).map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?,
        );
        records.push(
            CompactEspStore::put_json_serialized(NS_SOUL_OP, &receipt_key, &*report).map_err(
                |_| {
                    soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                    )
                },
            )?,
        );
        drop(receipt);
        let ev = MemoryStoreEvent::new(
            &ev_ref,
            MemoryStoreEventKind::MemoryControl,
            self.config.store.event_scope().clone(),
            now,
        )
        .with_plane(NS_SOUL_CONST)
        .with_record_key(&key);
        Ok(Box::new((tx_id, records, ev, report)))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn commit_soul_lifecycle_mutation(
        &self,
        owner: &SubjectSoulOwnerV1,
        st: Box<CompactSoulConstitutionalStateV1>,
        state_before: SubjectSoulLifecycleStateV1,
        intent_hex: &str,
        mor_intent_digest: &str,
        mor_id: MemoryMutationOperationIdentity,
        purge_private: bool,
        now: u64,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let staged = self.prepare_soul_lifecycle_commit_boxed(
            owner,
            st,
            state_before,
            intent_hex,
            mor_intent_digest,
            mor_id,
            purge_private,
            now,
            op,
        )?;
        let (tx_id, records, ev, report) = *staged;
        self.config
            .store
            .commit_records(&tx_id, records, vec![ev])
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::CapacityExceeded,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        Ok(*report)
    }
}
