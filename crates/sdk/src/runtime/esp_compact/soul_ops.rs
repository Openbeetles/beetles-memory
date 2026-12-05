//! Soul 4-Aggregate Storage & Lifecycle Operations for `target-esp` (`SPEH1` §3.1).
//!
//! Stores `SoulConstitutionalRootV1`, `SubjectInwardRecordV1`, `SubjectRelationshipOverlayV1`,
//! and `PrivateGarden` (`pg_doc`) with 100% fidelity across all Soul & Subject Memory dimensions.

use bm_core::memory::{
    compile_subject_soul_founding_core, normalize_private_garden_doc_path,
    plan_relationship_source_control, render_subject_soul_constitutional_block,
    subject_soul_lifecycle_intent_digest_v1, subject_soul_provision_intent_digest_v1,
    system_governor_subject_id, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, PrivateGardenDoc, PrivateGardenDocRecord,
    RelationshipDisclosureCeilingV1, RelationshipSourceConstitutionV1,
    RelationshipSourceControlAuthorityV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlIntentV1, RelationshipSourceControlOutcomeV1,
    RelationshipSourceControlReportV1, RelationshipSourceExpectedStateV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1,
    RelationshipSourceScopeManifestV1, SoulConstitutionalRootV1, SoulTurnSourceAdmissionV1,
    SoulTurnSourcePurposeV1, SubjectInwardRecordV1, SubjectKind, SubjectLifecycleState,
    SubjectRelationshipOverlayV1, SubjectSoulConstitutionalViewV1, SubjectSoulExpectedStateV1,
    SubjectSoulLifecycleActionV1, SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1, SubjectSoulOperatorSafeExportV1,
    SubjectSoulOwnerV1, SubjectSoulProvisionIntentV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionOriginV1, SubjectSoulRevisionProvenanceV1, SubjectSoulSourceAuthorityV1,
    SubjectSoulSourceReadAvailabilityV1, SubjectSoulTerminalActionV1,
    SubjectSoulTerminatedGenerationV1, VerifiedSubjectSoulReadViewV1, PRIVATE_GARDEN_MAX_DOC_BYTES,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::store::CompactMutation;
use crate::ops::{
    RelationshipSourceReadReportV1, RelationshipSourceSdkError, RelationshipSourceSdkOperation,
    RelationshipSourceSdkResult, SoulGovernanceSdkErrorDisposition,
    SubjectSoulGovernedDisclosureDispositionV1, SubjectSoulGovernedDisclosureReportV1,
    SubjectSoulGovernedDisclosureRequestV1, SubjectSoulSdkError, SubjectSoulSdkOperation,
    SubjectSoulSdkResult,
};
use crate::store_internal::event::{MemoryStoreEvent, MemoryStoreEventKind};

use super::store::CompactEspStore;
use super::MemoryRuntime;

pub(super) const NS_SOUL_CONST: &str = "soul_const";
pub(super) const NS_SOUL_INWARD: &str = "soul_inward";
pub(super) const NS_SOUL_REL: &str = "soul_rel";
pub(super) const NS_REL_SRC: &str = "rel_src";
pub(super) const NS_PG_DOC: &str = "pg_doc";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactSoulConstitutionalStateV1 {
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub state: SubjectSoulLifecycleStateV1,
    pub revision: Option<u64>,
    pub origin: Option<SubjectSoulRevisionOriginV1>,
    pub provenance: Option<SubjectSoulRevisionProvenanceV1>,
    pub material_digest: Option<String>,
    pub head_digest: String,
    pub manifest_digest: String,
    pub root: SoulConstitutionalRootV1,
    pub terminated_generations: Vec<SubjectSoulTerminatedGenerationV1>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRelationshipSourceRoot {
    source: RelationshipSourceConstitutionV1,
    manifest: RelationshipSourceScopeManifestV1,
}

pub(super) fn bare_hex_sha256(domain: &str, parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    h.update((domain.len() as u64).to_be_bytes());
    h.update(domain.as_bytes());
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p);
    }
    format!("{:x}", h.finalize())
}

pub(super) fn soul_sdk_err(
    operation: SubjectSoulSdkOperation,
    key: SubjectSoulLifecycleErrorKey,
    disposition: SoulGovernanceSdkErrorDisposition,
) -> SubjectSoulSdkError {
    SubjectSoulSdkError {
        operation,
        key,
        disposition,
    }
}

pub(super) fn soul_key_disposition(
    key: SubjectSoulLifecycleErrorKey,
) -> SoulGovernanceSdkErrorDisposition {
    use SoulGovernanceSdkErrorDisposition as D;
    use SubjectSoulLifecycleErrorKey as K;
    match key {
        K::TargetNotMounted | K::SubjectNotFound | K::TargetMustBeActiveAgentPersona => {
            D::RegistryRejected
        }
        K::AuthorityDenied => D::AuthorityRejected,
        K::InvalidFoundingCharter => D::ContractRejected,
        K::GenerationConflict | K::AlreadyInitialized | K::Archived | K::Deleted => {
            D::ExpectedStateConflict
        }
        K::OperationConflict => D::OperationConflict,
        K::CapacityExceeded => D::CapacityRejected,
        K::RepairRequired | K::SourceReviewRequired | K::RevisionSourceWithdrawn => {
            D::RepairRequired
        }
    }
}

impl MemoryRuntime {
    pub(super) fn mounted_soul_owner(
        &self,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulOwnerV1> {
        let desc = self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.mounted_subject_id)
            .ok_or_else(|| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::SubjectNotFound,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                )
            })?;
        if desc.kind != SubjectKind::AgentPersona
            || desc.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::TargetMustBeActiveAgentPersona,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let soul_id = desc
            .soul_binding
            .as_ref()
            .map(|b| b.soul_id.clone())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::TargetMustBeActiveAgentPersona,
                    SoulGovernanceSdkErrorDisposition::RegistryRejected,
                )
            })?;
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: self.config.memory_space_id.clone(),
            subject_id: desc.subject_id.clone(),
            soul_id,
        };
        owner
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        Ok(owner)
    }

    pub(super) fn soul_const_key(owner: &SubjectSoulOwnerV1) -> String {
        format!(
            "sc:{}",
            &bare_hex_sha256(
                "soul_const_key",
                &[
                    owner.memory_space_id.as_bytes(),
                    owner.subject_id.as_bytes(),
                    owner.soul_id.as_bytes()
                ]
            )[..24]
        )
    }

    pub(super) fn soul_inward_key(&self) -> String {
        format!(
            "si:{}",
            &bare_hex_sha256(
                "soul_inward_key",
                &[
                    self.config.memory_space_id.as_bytes(),
                    self.config.subject_id.as_bytes()
                ]
            )[..24]
        )
    }

    pub(super) fn soul_rel_key(&self) -> String {
        format!(
            "sr:{}",
            &bare_hex_sha256(
                "soul_rel_key",
                &[
                    self.config.memory_space_id.as_bytes(),
                    self.config.subject_id.as_bytes(),
                    self.config.scope.chat_id.as_bytes()
                ]
            )[..24]
        )
    }

    pub(super) fn closure_certificate_digest(&self, tag: &str) -> String {
        bare_hex_sha256(
            "compact_esp_open_closure_v1",
            &[
                self.config.store.store_authority_digest().as_bytes(),
                self.config.memory_space_id.as_bytes(),
                tag.as_bytes(),
            ],
        )
    }

    pub(super) fn self_governance_capability_digest(&self) -> String {
        bare_hex_sha256(
            "compact_esp_soul_self_gov_v1",
            &[
                self.config.store.store_authority_digest().as_bytes(),
                self.config.memory_space_id.as_bytes(),
                self.config.subject_id.as_bytes(),
            ],
        )
    }

    #[inline(never)]
    pub(super) fn load_soul_const(
        &self,
        owner: &SubjectSoulOwnerV1,
    ) -> Result<Option<Box<CompactSoulConstitutionalStateV1>>> {
        self.config
            .store
            .get_json_boxed(NS_SOUL_CONST, &Self::soul_const_key(owner))
    }

    #[inline(never)]
    pub(super) fn load_soul_inward(&self) -> Result<Box<SubjectInwardRecordV1>> {
        Ok(self
            .config
            .store
            .get_json_boxed(NS_SOUL_INWARD, &self.soul_inward_key())?
            .unwrap_or_default())
    }

    #[inline(never)]
    pub(super) fn load_soul_rel(&self) -> Result<Box<SubjectRelationshipOverlayV1>> {
        Ok(self
            .config
            .store
            .get_json_boxed(NS_SOUL_REL, &self.soul_rel_key())?
            .unwrap_or_default())
    }

    pub(super) fn upsert_private_garden_record(
        &self,
        path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<(CompactMutation, PrivateGardenDocRecord)> {
        let norm_path = normalize_private_garden_doc_path(path)?;
        if content.len() > PRIVATE_GARDEN_MAX_DOC_BYTES {
            return Err(Error::config_code(
                "private_garden",
                "doc_exceeds_byte_budget",
            ));
        }
        let subj_tag = &bare_hex_sha256("pg_subj", &[self.config.subject_id.as_bytes()])[..12];
        let path_tag = &bare_hex_sha256("pg_path", &[norm_path.as_bytes()])[..16];
        let key = format!("pg:{subj_tag}:{path_tag}");
        let prior_rev = self
            .config
            .store
            .get_json::<PrivateGardenDoc>(NS_PG_DOC, &key)?
            .map_or(0, |d| d.revision);
        let next_rev = prior_rev.saturating_add(1);
        let preview: String = content.chars().take(96).collect();
        let record = PrivateGardenDocRecord {
            path: norm_path.clone(),
            updated_at: now_secs,
            revision: next_rev,
            bytes: content.len(),
            preview,
        };
        let doc = PrivateGardenDoc {
            path: norm_path,
            content: content.to_owned(),
            updated_at: now_secs,
            revision: next_rev,
        };
        let redo = CompactEspStore::put_json_serialized(NS_PG_DOC, &key, &doc)?;
        Ok((redo, record))
    }

    pub(super) fn current_soul_turn_source_admission(
        &self,
    ) -> Result<Option<SoulTurnSourceAdmissionV1>> {
        let Ok(owner) = self.mounted_soul_owner(SubjectSoulSdkOperation::Project) else {
            return Ok(None);
        };
        let basis = match self.load_soul_const(&owner)? {
            None => SubjectSoulExpectedStateV1::PristineAbsent {
                closure_certificate_digest: self.closure_certificate_digest(&owner.soul_id),
            },
            Some(st) => {
                if !matches!(
                    st.state,
                    SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                ) {
                    return Ok(None);
                }
                SubjectSoulExpectedStateV1::Exact {
                    generation: st.generation,
                    revision: st.revision,
                    lifecycle_state: st.state,
                    head_digest: st.head_digest,
                    manifest_digest: st.manifest_digest,
                }
            }
        };
        Ok(Some(SoulTurnSourceAdmissionV1 {
            purpose: SoulTurnSourcePurposeV1::Growth,
            owner,
            basis,
        }))
    }

    pub(super) fn render_active_soul_constitutional_section(
        &self,
        selector: Option<&SubjectSoulReadSelectorV1>,
        max_len: usize,
    ) -> Result<Option<String>> {
        let Ok(owner) = self.mounted_soul_owner(SubjectSoulSdkOperation::Project) else {
            return Ok(None);
        };
        let Some(st) = self.load_soul_const(&owner)? else {
            return Ok(None);
        };
        if st.state != SubjectSoulLifecycleStateV1::Active {
            return Ok(None);
        }
        if let Some(SubjectSoulReadSelectorV1::Exact {
            generation,
            revision,
            material_digest,
        }) = selector
        {
            if st.generation != *generation
                || st.revision != Some(*revision)
                || st.material_digest.as_deref() != Some(material_digest.as_str())
            {
                return Err(Error::conflict(
                    "subject_soul_selector_mismatch",
                    "requested SubjectSoulReadSelectorV1 does not match active generation",
                ));
            }
        }
        let (Some(core), Some(provenance), Some(material_digest)) = (
            st.root.self_authored_core,
            st.provenance,
            st.material_digest,
        ) else {
            return Ok(None);
        };
        let view = Box::new(SubjectSoulConstitutionalViewV1 {
            core: *core,
            provenance,
            material_digest,
        });
        render_subject_soul_constitutional_block(&view, max_len)
            .map_err(|e| Error::config("subject_soul_render", e.to_string()))
    }

    #[inline(never)]
    pub fn read_subject_soul(
        &self,
        request: SubjectSoulReadRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulReadOutcomeV1> {
        self.shared_runtime_budget();
        let op = SubjectSoulSdkOperation::Read;
        request
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        if request.view != SubjectSoulReadViewV1::OperatorSafe
            || !self.config.privacy_policy.operator_inspection_allowed
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        self.read_subject_soul_internal(&request, op)
    }

    #[inline(never)]
    fn read_subject_soul_internal(
        &self,
        request: &SubjectSoulReadRequestV1,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulReadOutcomeV1> {
        let owner = self.mounted_soul_owner(op)?;
        if request.target_subject_id != owner.subject_id {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::TargetNotMounted,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let Some(st) = self.load_soul_const(&owner).map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?
        else {
            if matches!(request.selector, SubjectSoulReadSelectorV1::Exact { .. }) {
                return Err(soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
            return Ok(SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                memory_space_id: owner.memory_space_id,
                subject_id: owner.subject_id,
                soul_id: owner.soul_id,
                generation: 1,
                closure_certificate_digest: self.closure_certificate_digest("unseeded"),
            });
        };
        Self::build_read_outcome_from_state(st, request, op)
    }

    #[inline(never)]
    fn build_read_outcome_from_state(
        st: Box<CompactSoulConstitutionalStateV1>,
        request: &SubjectSoulReadRequestV1,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulReadOutcomeV1> {
        if let SubjectSoulReadSelectorV1::Exact {
            generation,
            revision,
            material_digest,
        } = &request.selector
        {
            if st.generation != *generation
                || st.revision != Some(*revision)
                || st.material_digest.as_deref() != Some(material_digest.as_str())
            {
                return Err(soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::GenerationConflict,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
        }
        if st.state == SubjectSoulLifecycleStateV1::Deleted {
            if let Some(term) = st.terminated_generations.last().cloned() {
                return Ok(SubjectSoulReadOutcomeV1::TerminatedGeneration {
                    memory_space_id: st.memory_space_id,
                    subject_id: st.subject_id,
                    soul_id: st.soul_id,
                    terminal: Box::new(term),
                });
            }
        }
        let runtime_private_core = if request.view == SubjectSoulReadViewV1::RuntimePrivate
            && st.state == SubjectSoulLifecycleStateV1::Active
        {
            st.root.self_authored_core.as_deref().cloned()
        } else {
            None
        };
        let mut view = Box::new(VerifiedSubjectSoulReadViewV1 {
            source_read_availability: SubjectSoulSourceReadAvailabilityV1::Available,
            memory_space_id: st.memory_space_id,
            subject_id: st.subject_id,
            soul_id: st.soul_id,
            state: st.state,
            generation: st.generation,
            revision: st.revision,
            material_digest: st.material_digest,
            origin: st.origin,
            requested_view: request.view,
            runtime_private_core,
            governed_disclosure: None,
            head_digest: st.head_digest,
            manifest_digest: st.manifest_digest,
        });
        let view_ref: &mut VerifiedSubjectSoulReadViewV1 = &mut view;
        view_ref
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        Ok(SubjectSoulReadOutcomeV1::Verified { view })
    }

    #[inline(never)]
    pub fn export_subject_soul_operator_safe(
        &self,
        selector: SubjectSoulReadSelectorV1,
    ) -> SubjectSoulSdkResult<SubjectSoulOperatorSafeExportV1> {
        self.shared_runtime_budget();
        let op = SubjectSoulSdkOperation::Export;
        if !self.config.privacy_policy.export_allowed
            || !self.config.privacy_policy.operator_inspection_allowed
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        let owner = self.mounted_soul_owner(op)?;
        let outcome = self.read_subject_soul_internal(
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            op,
        )?;
        let terminated = self
            .load_soul_const(&owner)
            .ok()
            .flatten()
            .map(|s| s.terminated_generations)
            .unwrap_or_default();
        let export = match outcome {
            SubjectSoulReadOutcomeV1::ImplicitUnseeded {
                subject_id,
                soul_id,
                generation,
                ..
            } => SubjectSoulOperatorSafeExportV1 {
                subject_id,
                soul_id,
                state: SubjectSoulLifecycleStateV1::Unseeded,
                generation,
                revision: None,
                material_digest: None,
                origin: None,
                terminated_generations: Vec::new(),
            },
            SubjectSoulReadOutcomeV1::Verified { view } => SubjectSoulOperatorSafeExportV1 {
                subject_id: view.subject_id,
                soul_id: view.soul_id,
                state: view.state,
                generation: view.generation,
                revision: view.revision,
                material_digest: view.material_digest,
                origin: view.origin,
                terminated_generations: terminated,
            },
            SubjectSoulReadOutcomeV1::TerminatedGeneration {
                subject_id,
                soul_id,
                terminal,
                ..
            } => SubjectSoulOperatorSafeExportV1 {
                subject_id,
                soul_id,
                state: SubjectSoulLifecycleStateV1::Deleted,
                generation: terminal.generation,
                revision: None,
                material_digest: None,
                origin: None,
                terminated_generations: vec![*terminal],
            },
        };
        export
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        Ok(export)
    }

    #[inline(never)]
    pub fn disclose_subject_soul_governed(
        &self,
        request: SubjectSoulGovernedDisclosureRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulGovernedDisclosureReportV1> {
        self.shared_runtime_budget();
        let op = SubjectSoulSdkOperation::Read;
        if request.relationship_id.trim().is_empty() {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            ));
        }
        let read = self.read_subject_soul_internal(
            &SubjectSoulReadRequestV1 {
                target_subject_id: request.target_subject_id,
                selector: request.selector,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            op,
        )?;
        let soul_material_digest = match &read {
            SubjectSoulReadOutcomeV1::Verified { view }
                if view.state == SubjectSoulLifecycleStateV1::Active =>
            {
                view.material_digest.clone()
            }
            _ => None,
        };
        Ok(SubjectSoulGovernedDisclosureReportV1 {
            disposition: SubjectSoulGovernedDisclosureDispositionV1::Refused,
            disclosure_ceiling: RelationshipDisclosureCeilingV1::RefusalOnly,
            governed_text: Some(
                "Disclosure refused: no verified relationship-governance projection.".to_owned(),
            ),
            soul_material_digest,
            relationship_source_digest: None,
            immutable_read_state_digest: format!(
                "sha256:{}",
                self.config.store.state_digest().map_err(|_| soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired
                ))?
            ),
        })
    }

    #[inline(never)]
    pub fn provision_subject_soul(
        &self,
        intent: SubjectSoulProvisionIntentV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        self.shared_runtime_budget();
        let op = SubjectSoulSdkOperation::Provision;
        intent
            .validate_canonical()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        let owner = self.mounted_soul_owner(op)?;
        let SubjectSoulProvisionIntentV1::Founding {
            operation_id,
            human_actor_subject_id,
            charter,
            source_asserted_at,
        } = &intent
        else {
            if self
                .load_soul_const(&owner)
                .map_err(|_| {
                    soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?
                .is_some()
            {
                return Err(soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::AlreadyInitialized,
                    SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                ));
            }
            return Ok(SubjectSoulMutationReportV1 {
                outcome: SubjectSoulMutationOutcomeV1::UnseededNoEffect,
                state_before: SubjectSoulLifecycleStateV1::Unseeded,
                state_after: SubjectSoulLifecycleStateV1::Unseeded,
                generation: 1,
                revision: None,
                head_digest: None,
                transaction_id: None,
                durable_receipt_ref: None,
                replayed: false,
                safe_event_ref: None,
            });
        };
        let human = self
            .config
            .subject_registry
            .subject(human_actor_subject_id)
            .ok_or_else(|| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::AuthorityDenied,
                    SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                )
            })?;
        if human.kind != SubjectKind::HumanUser
            || human.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        let intent_hex = subject_soul_provision_intent_digest_v1(&owner, &intent)
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        let mor_intent_digest = format!("sha256:{intent_hex}");
        let mor_id = MemoryMutationOperationIdentity::new(
            operation_id,
            &owner.memory_space_id,
            &owner.subject_id,
            human_actor_subject_id,
            MemoryMutationOperationKind::SoulProvision,
        )
        .map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::OperationConflict,
                SoulGovernanceSdkErrorDisposition::OperationConflict,
            )
        })?;
        if let Some(existing_mor) = self.config.store.read_mor_receipt(&mor_id).map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })? {
            if existing_mor.intent_digest != mor_intent_digest {
                return Err(soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::OperationConflict,
                    SoulGovernanceSdkErrorDisposition::OperationConflict,
                ));
            }
            let st = self.load_soul_const(&owner).map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?;
            return Ok(SubjectSoulMutationReportV1 {
                outcome: SubjectSoulMutationOutcomeV1::Replayed,
                state_before: SubjectSoulLifecycleStateV1::Unseeded,
                state_after: SubjectSoulLifecycleStateV1::Active,
                generation: st.as_ref().map_or(1, |s| s.generation),
                revision: Some(1),
                head_digest: Some(
                    st.as_ref()
                        .map_or_else(|| intent_hex.clone(), |s| s.head_digest.clone()),
                ),
                transaction_id: Some(existing_mor.transaction_id.clone()),
                durable_receipt_ref: Some(mor_id.storage_key()),
                replayed: true,
                safe_event_ref: Some(format!("ev-soul-{}", &intent_hex[..16])),
            });
        }
        if self
            .load_soul_const(&owner)
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?
            .is_some()
        {
            return Err(soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::AlreadyInitialized,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        self.commit_founding_soul_provision(
            &owner,
            charter,
            human_actor_subject_id,
            *source_asserted_at,
            operation_id,
            &intent_hex,
            &mor_intent_digest,
            mor_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn commit_founding_soul_provision(
        &self,
        owner: &SubjectSoulOwnerV1,
        charter: &bm_core::memory::SubjectSoulFoundingCharterSeedV1,
        human_actor_subject_id: &str,
        source_asserted_at: Option<u64>,
        operation_id: &str,
        intent_hex: &str,
        mor_intent_digest: &str,
        mor_id: MemoryMutationOperationIdentity,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let op = SubjectSoulSdkOperation::Provision;
        let now = self.config.clock.now_secs().max(1);
        let core = Box::new(
            compile_subject_soul_founding_core(charter, now)
                .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?,
        );
        let provenance = SubjectSoulRevisionProvenanceV1 {
            origin: SubjectSoulRevisionOriginV1::HumanFoundingCharter,
            source_authority: SubjectSoulSourceAuthorityV1::ActiveHumanUser,
            source_subject_id: human_actor_subject_id.to_owned(),
            source_asserted_at,
            recorded_at: now,
            operation_ref: Some(operation_id.to_owned()),
            proposal_ref: None,
            source_refs: Vec::new(),
        };
        provenance
            .validate_contract()
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
        let core_bytes = bm_core::compact_runtime::json::to_vec(&*core).unwrap_or_default();
        let material_digest =
            bare_hex_sha256("soul_material_v1", &[&core_bytes, intent_hex.as_bytes()]);
        let manifest_digest =
            bare_hex_sha256("soul_manifest_v1", &[material_digest.as_bytes(), b"gen1"]);
        let head_digest = bare_hex_sha256(
            "soul_head_v1",
            &[material_digest.as_bytes(), manifest_digest.as_bytes()],
        );
        let state_doc = Box::new(CompactSoulConstitutionalStateV1 {
            memory_space_id: owner.memory_space_id.clone(),
            subject_id: owner.subject_id.clone(),
            soul_id: owner.soul_id.clone(),
            generation: 1,
            state: SubjectSoulLifecycleStateV1::Active,
            revision: Some(1),
            origin: Some(SubjectSoulRevisionOriginV1::HumanFoundingCharter),
            provenance: Some(provenance),
            material_digest: Some(material_digest),
            head_digest: head_digest.clone(),
            manifest_digest,
            root: SoulConstitutionalRootV1 {
                schema_version: bm_core::memory::SOUL_AGGREGATE_SCHEMA_VERSION,
                self_authored_core: Some(core),
                core_revision_ledger: Some(Box::default()),
                autonomy_strategy: None,
                world_sense: None,
            },
            terminated_generations: Vec::new(),
            updated_at: now,
        });
        let tx_id = format!(
            "sha256:{}",
            bare_hex_sha256("soul_tx", &[intent_hex.as_bytes()])
        );
        let effect_digest = format!("sha256:{head_digest}");
        let receipt = MemoryMutationReceipt::new(
            mor_id.clone(),
            mor_intent_digest,
            &effect_digest,
            &tx_id,
            MemoryMutationEffect::Changed,
            1,
            now,
        )
        .map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let key = Self::soul_const_key(owner);
        let r1 = CompactEspStore::put_json_serialized(NS_SOUL_CONST, &key, &*state_doc).map_err(
            |_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            },
        )?;
        let r2 = CompactEspStore::build_mor_record(&mor_id, &receipt).map_err(|_| {
            soul_sdk_err(
                op,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
            )
        })?;
        let ev_ref = format!("ev-soul-{}", &intent_hex[..16]);
        let ev = MemoryStoreEvent::new(
            &ev_ref,
            MemoryStoreEventKind::MemoryControl,
            self.config.store.event_scope().clone(),
            now,
        )
        .with_plane(NS_SOUL_CONST)
        .with_record_key(&key);
        self.config
            .store
            .commit_records(&tx_id, vec![r1, r2], vec![ev])
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::CapacityExceeded,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        Ok(SubjectSoulMutationReportV1 {
            outcome: SubjectSoulMutationOutcomeV1::Committed,
            state_before: SubjectSoulLifecycleStateV1::Unseeded,
            state_after: SubjectSoulLifecycleStateV1::Active,
            generation: 1,
            revision: Some(1),
            head_digest: Some(head_digest),
            transaction_id: Some(tx_id),
            durable_receipt_ref: Some(mor_id.storage_key()),
            replayed: false,
            safe_event_ref: Some(ev_ref),
        })
    }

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
    fn mutate_subject_soul_inner(
        &self,
        request: SubjectSoulLifecycleMutationRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let op = Self::op_for_soul_action(&request.action);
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
        let actor_id = match &request.authority {
            SubjectSoulLifecycleAuthorityV1::SelfGovernance { capability_digest } => {
                if capability_digest != &self.self_governance_capability_digest() {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::AuthorityDenied,
                        SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                    ));
                }
                owner.subject_id.clone()
            }
            SubjectSoulLifecycleAuthorityV1::Maintenance {
                system_actor_subject_id,
            } => {
                if system_actor_subject_id
                    != &system_governor_subject_id(&self.config.identity.owner_id)
                {
                    return Err(soul_sdk_err(
                        op,
                        SubjectSoulLifecycleErrorKey::AuthorityDenied,
                        SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                    ));
                }
                system_actor_subject_id.clone()
            }
            SubjectSoulLifecycleAuthorityV1::Destructive {
                system_actor_subject_id,
                ..
            } => system_actor_subject_id.clone(),
            SubjectSoulLifecycleAuthorityV1::Provision { .. } => {
                return Err(soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::AuthorityDenied,
                    SoulGovernanceSdkErrorDisposition::AuthorityRejected,
                ));
            }
        };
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
        let intent_hex = subject_soul_lifecycle_intent_digest_v1(&owner, &request)
            .map_err(|e| soul_sdk_err(op, e.key, soul_key_disposition(e.key)))?;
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
                st.generation = next_gen;
                st.state = SubjectSoulLifecycleStateV1::Unseeded;
                st.revision = None;
                st.origin = None;
                st.provenance = None;
                st.root = SoulConstitutionalRootV1::default();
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
                st.provenance = Some(SubjectSoulRevisionProvenanceV1 {
                    origin: SubjectSoulRevisionOriginV1::HumanFoundingCharter,
                    source_authority: SubjectSoulSourceAuthorityV1::ActiveHumanUser,
                    source_subject_id: human_confirmation.human_subject_id.clone(),
                    source_asserted_at: *source_asserted_at,
                    recorded_at: now,
                    operation_ref: Some(request.operation_id.clone()),
                    proposal_ref: None,
                    source_refs: Vec::new(),
                });
                st.material_digest = Some(mat);
                st.root.self_authored_core = Some(core);
            }
        }
        let _ = actor_id;
        self.commit_soul_lifecycle_mutation(&owner, st, state_before, &intent_hex, now, op)
    }

    #[inline(never)]
    fn commit_soul_lifecycle_mutation(
        &self,
        owner: &SubjectSoulOwnerV1,
        mut st: Box<CompactSoulConstitutionalStateV1>,
        state_before: SubjectSoulLifecycleStateV1,
        intent_hex: &str,
        now: u64,
        op: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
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
        let ev_ref = format!("ev-soul-mut-{}", &intent_hex[..16]);
        let ev = MemoryStoreEvent::new(
            &ev_ref,
            MemoryStoreEventKind::MemoryControl,
            self.config.store.event_scope().clone(),
            now,
        )
        .with_plane(NS_SOUL_CONST)
        .with_record_key(&key);
        self.config
            .store
            .commit_records(&tx_id, vec![rec], vec![ev])
            .map_err(|_| {
                soul_sdk_err(
                    op,
                    SubjectSoulLifecycleErrorKey::CapacityExceeded,
                    SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                )
            })?;
        Ok(SubjectSoulMutationReportV1 {
            outcome: SubjectSoulMutationOutcomeV1::Committed,
            state_before,
            state_after: st.state,
            generation: st.generation,
            revision: st.revision,
            head_digest: Some(st.head_digest),
            transaction_id: Some(tx_id),
            durable_receipt_ref: Some(format!("mor:{}", &intent_hex[..24])),
            replayed: false,
            safe_event_ref: Some(ev_ref),
        })
    }

    pub fn relationship_source_pristine_expected_state(
        &self,
        relationship_id: &str,
    ) -> RelationshipSourceSdkResult<RelationshipSourceExpectedStateV1> {
        self.shared_runtime_budget();
        let rel = relationship_id.trim();
        if rel.is_empty() {
            return Err(RelationshipSourceSdkError {
                operation: RelationshipSourceSdkOperation::Control,
                key: RelationshipSourceControlErrorKeyV1::TargetMismatch,
                disposition: SoulGovernanceSdkErrorDisposition::ContractRejected,
            });
        }
        let key = format!(
            "rs:{}",
            &bare_hex_sha256(
                "rel_src",
                &[self.config.memory_space_id.as_bytes(), rel.as_bytes()]
            )[..24]
        );
        if self
            .config
            .store
            .get_raw(NS_REL_SRC, &key)
            .map_err(|_| RelationshipSourceSdkError {
                operation: RelationshipSourceSdkOperation::Control,
                key: RelationshipSourceControlErrorKeyV1::RepairRequired,
                disposition: SoulGovernanceSdkErrorDisposition::RepairRequired,
            })?
            .is_some()
        {
            return Err(RelationshipSourceSdkError {
                operation: RelationshipSourceSdkOperation::Control,
                key: RelationshipSourceControlErrorKeyV1::RevisionConflict,
                disposition: SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            });
        }
        Ok(RelationshipSourceExpectedStateV1::PristineAbsent {
            closure_certificate_digest: self.closure_certificate_digest(rel),
        })
    }

    pub fn control_relationship_source(
        &self,
        intent: RelationshipSourceControlIntentV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceControlReportV1> {
        self.shared_runtime_budget();
        let op = RelationshipSourceSdkOperation::Control;
        if !matches!(
            intent.authority,
            RelationshipSourceControlAuthorityV1::HumanUser { .. }
        ) {
            return Err(RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                disposition: SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            });
        }
        intent
            .validate_contract()
            .map_err(|_| RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                disposition: SoulGovernanceSdkErrorDisposition::ContractRejected,
            })?;
        let key = format!(
            "rs:{}",
            &bare_hex_sha256(
                "rel_src",
                &[
                    intent.memory_space_id.as_bytes(),
                    intent.relationship_id.as_bytes()
                ]
            )[..24]
        );
        let prior = self
            .config
            .store
            .get_json_boxed::<StoredRelationshipSourceRoot>(NS_REL_SRC, &key)
            .map_err(|_| RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::RepairRequired,
                disposition: SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
            })?;
        let now = self.config.clock.now_secs().max(1);
        let plan = plan_relationship_source_control(
            &intent,
            prior.as_ref().map(|p| &p.source),
            prior.as_ref().map(|p| &p.manifest),
            now,
        )
        .map_err(|_| RelationshipSourceSdkError {
            operation: op,
            key: RelationshipSourceControlErrorKeyV1::RevisionConflict,
            disposition: SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
        })?;
        let stored = StoredRelationshipSourceRoot {
            source: plan.post_source.clone(),
            manifest: plan.post_manifest.clone(),
        };
        let rec =
            CompactEspStore::put_json_serialized(NS_REL_SRC, &key, &stored).map_err(|_| {
                RelationshipSourceSdkError {
                    operation: op,
                    key: RelationshipSourceControlErrorKeyV1::RepairRequired,
                    disposition: SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
                }
            })?;
        let tx_id = format!("sha256:{}", &plan.intent_digest);
        self.config
            .store
            .commit_records(&tx_id, vec![rec], Vec::new())
            .map_err(|_| RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::CapacityExceeded,
                disposition: SoulGovernanceSdkErrorDisposition::StoreCommitRejected,
            })?;
        Ok(RelationshipSourceControlReportV1 {
            outcome: RelationshipSourceControlOutcomeV1::Committed,
            action: plan.action,
            revision: plan.post_source.revision,
            state: plan.post_source.state,
            source_digest: plan.post_source.content_digest,
            manifest_digest: plan.post_manifest.closure_digest,
            intent_digest: plan.intent_digest,
            transaction_id: tx_id,
            durable_receipt_ref: format!(
                "mor:{}",
                &stored.source.content_digest[..24.min(stored.source.content_digest.len())]
            ),
            replayed: false,
            safe_event_ref: format!("ev-rel-{}", stored.source.revision),
        })
    }

    pub fn read_relationship_source(
        &self,
        request: RelationshipSourceReadRequestV1,
    ) -> RelationshipSourceSdkResult<RelationshipSourceReadReportV1> {
        self.shared_runtime_budget();
        let op = RelationshipSourceSdkOperation::Read;
        request
            .validate_contract()
            .map_err(|_| RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::TargetMismatch,
                disposition: SoulGovernanceSdkErrorDisposition::ContractRejected,
            })?;
        let key = format!(
            "rs:{}",
            &bare_hex_sha256(
                "rel_src",
                &[
                    request.memory_space_id.as_bytes(),
                    request.relationship_id.as_bytes()
                ]
            )[..24]
        );
        let stored: StoredRelationshipSourceRoot = self
            .config
            .store
            .get_json(NS_REL_SRC, &key)
            .ok()
            .flatten()
            .ok_or(RelationshipSourceSdkError {
                operation: op,
                key: RelationshipSourceControlErrorKeyV1::RevisionConflict,
                disposition: SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            })?;
        if let RelationshipSourceReadSelectorV1::Exact {
            revision,
            ref source_digest,
        } = request.selector
        {
            if stored.source.revision != revision || &stored.source.content_digest != source_digest
            {
                return Err(RelationshipSourceSdkError {
                    operation: op,
                    key: RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    disposition: SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
                });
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
                self.config
                    .store
                    .state_digest()
                    .map_err(|_| RelationshipSourceSdkError {
                        operation: op,
                        key: RelationshipSourceControlErrorKeyV1::RepairRequired,
                        disposition: SoulGovernanceSdkErrorDisposition::RepairRequired
                    })?
            ),
        })
    }
}
