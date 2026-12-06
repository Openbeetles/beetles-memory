#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl PrivateGardenStore for PlanningSubjectSoulGenerationStores {
    fn list(&self, mounted_subject_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        if mounted_subject_id != self.base.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_generation_layer_plan",
                "private garden list escaped the mounted Soul owner",
            ));
        }
        let prefix = private_garden_storage_key_prefix(mounted_subject_id);
        let mut records = self
            .base
            .list(mounted_subject_id, usize::MAX)?
            .into_iter()
            .map(|record| (record.path.clone(), record))
            .collect::<BTreeMap<_, _>>();
        for ((layer, key), value) in self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|((layer, key), _)| {
                *layer == SubjectSoulGenerationLayerKindV1::PrivateGarden
                    && key.starts_with(&prefix)
            })
        {
            let _ = layer;
            let path = key.trim_start_matches(&prefix).to_string();
            match value {
                Some(value) => {
                    let doc = serde_json::from_value::<PrivateGardenDoc>(value.clone()).map_err(
                        |error| {
                            Error::config(
                                "subject_soul_generation_layer_plan",
                                format!("private garden planning body is invalid: {error}"),
                            )
                        },
                    )?;
                    records.insert(path, private_garden_doc_record(&doc));
                }
                None => {
                    records.remove(&path);
                }
            }
        }
        let mut rows = records.into_values().collect::<Vec<_>>();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        if limit > 0 {
            rows.truncate(limit);
        }
        Ok(rows)
    }

    fn read(&self, mounted_subject_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        if mounted_subject_id != self.base.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_generation_layer_plan",
                "private garden read escaped the mounted Soul owner",
            ));
        }
        let path = normalize_private_garden_doc_path(doc_path)?;
        self.get_typed(
            SubjectSoulGenerationLayerKindV1::PrivateGarden,
            &private_garden_storage_key(mounted_subject_id, &path),
        )
    }

    fn write(
        &self,
        mounted_subject_id: &str,
        doc_path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        if content.len() > PRIVATE_GARDEN_MAX_DOC_BYTES {
            return Err(Error::config(
                "subject_soul_generation_layer_plan",
                "private garden document exceeds the governed byte budget",
            ));
        }
        let path = normalize_private_garden_doc_path(doc_path)?;
        let revision = self
            .read(mounted_subject_id, &path)?
            .map_or(1, |doc| doc.revision.saturating_add(1));
        let doc = PrivateGardenDoc {
            path: path.clone(),
            content: content.to_string(),
            updated_at: now_secs,
            revision,
        };
        self.set_typed(
            SubjectSoulGenerationLayerKindV1::PrivateGarden,
            &private_garden_storage_key(mounted_subject_id, &path),
            &doc,
        )?;
        Ok(private_garden_doc_record(&doc))
    }

    fn move_doc(
        &self,
        mounted_subject_id: &str,
        from_path: &str,
        to_path: &str,
        now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        let Some(from) = self.read(mounted_subject_id, from_path)? else {
            return Ok(None);
        };
        let moved = self.write(mounted_subject_id, to_path, &from.content, now_secs)?;
        self.delete(mounted_subject_id, from_path)?;
        Ok(Some(moved))
    }

    fn delete(&self, mounted_subject_id: &str, doc_path: &str) -> Result<bool> {
        let path = normalize_private_garden_doc_path(doc_path)?;
        let existed = self.read(mounted_subject_id, &path)?.is_some();
        if existed {
            self.clear_typed(
                SubjectSoulGenerationLayerKindV1::PrivateGarden,
                &private_garden_storage_key(mounted_subject_id, &path),
            )?;
        }
        Ok(existed)
    }
}

impl SelfAuthoredCoreStore for VerifiedSubjectSoulProjectionStores {
    fn get(&self, scope_id: &str) -> Result<Option<SelfAuthoredCore>> {
        if scope_id != self.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_projection_read",
                "Self-Authored Core read escaped the verified mounted Soul owner",
            ));
        }
        for document in self
            .documents
            .values()
            .filter(|document| document.namespace == "self_authored_core")
        {
            self.persona.mark_sources(&document.source_lineage)?;
        }
        Ok(self.core.clone())
    }

    fn set(&self, _scope_id: &str, _core: &SelfAuthoredCore) -> Result<()> {
        Err(Error::config(
            "subject_soul_projection_read",
            "verified projection read store is immutable",
        ))
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Err(Error::config(
            "subject_soul_projection_read",
            "verified projection read store is immutable",
        ))
    }
}

impl CoreRevisionLedgerStore for VerifiedSubjectSoulProjectionStores {
    fn get(&self, scope_id: &str) -> Result<Option<CoreRevisionLedger>> {
        if scope_id != self.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_projection_read",
                "Core revision ledger read escaped the verified mounted Soul owner",
            ));
        }
        if !self.ledger_source_redacted {
            for document in self
                .documents
                .values()
                .filter(|document| document.namespace == "core_revision_ledger")
            {
                self.persona.mark_sources(&document.source_lineage)?;
            }
        }
        Ok(self.ledger.clone())
    }

    fn set(&self, _scope_id: &str, _ledger: &CoreRevisionLedger) -> Result<()> {
        Self::reject_write("subject_soul_projection_read")
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Self::reject_write("subject_soul_projection_read")
    }
}

macro_rules! impl_verified_subject_soul_keyed_store {
    ($trait_name:ident, $value_ty:ty, $namespace:literal) => {
        impl $trait_name for VerifiedSubjectSoulProjectionStores {
            fn get(&self, key: &str) -> Result<Option<$value_ty>> {
                self.get_typed($namespace, key)
            }

            fn set(&self, _key: &str, _value: &$value_ty) -> Result<()> {
                Self::reject_write("subject_soul_projection_read")
            }

            fn clear(&self, _key: &str) -> Result<()> {
                Self::reject_write("subject_soul_projection_read")
            }
        }
    };
}

impl_verified_subject_soul_keyed_store!(SelfModelStore, SelfModel, "self_model");

impl_verified_subject_soul_keyed_store!(SelfContinuityStore, SelfContinuity, "self_continuity");

impl_verified_subject_soul_keyed_store!(
    RelationshipPortfolioStore,
    RelationshipPortfolio,
    "relationship_portfolio"
);

impl_verified_subject_soul_keyed_store!(
    RelationshipTopologyStore,
    RelationshipTopology,
    "relationship_topology"
);

impl_verified_subject_soul_keyed_store!(
    AutonomyStrategyStore,
    AutonomyStrategy,
    "autonomy_strategy"
);

impl_verified_subject_soul_keyed_store!(OuterVoiceStore, OuterVoice, "outer_voice");

impl_verified_subject_soul_keyed_store!(InnerLifeStore, InnerLife, "inner_life");

impl_verified_subject_soul_keyed_store!(
    FeltSignificanceStore,
    FeltSignificance,
    "felt_significance"
);

impl_verified_subject_soul_keyed_store!(
    TemperamentContinuityStore,
    TemperamentContinuity,
    "temperament_continuity"
);

impl_verified_subject_soul_keyed_store!(InnerConflictStore, InnerConflict, "inner_conflict");

impl_verified_subject_soul_keyed_store!(MentalPrivacyStore, MentalPrivacyState, "mental_privacy");

impl_verified_subject_soul_keyed_store!(PrivateDocStore, PrivateDocWorkspace, "private_doc");

impl PrivateGardenStore for VerifiedSubjectSoulProjectionStores {
    fn list(&self, mounted_subject_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        if mounted_subject_id != self.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_projection_read",
                "private garden list escaped the verified mounted Soul owner",
            ));
        }
        let prefix = private_garden_storage_key_prefix(mounted_subject_id);
        let mut records = self
            .documents
            .iter()
            .filter(|((namespace, key), _)| {
                namespace == "private_garden" && key.starts_with(&prefix)
            })
            .map(|(_, document)| {
                self.persona.mark_sources(&document.source_lineage)?;
                serde_json::from_value::<PrivateGardenDoc>(document.body.clone())
                    .map(|doc| private_garden_doc_record(&doc))
                    .map_err(|error| {
                        Error::config(
                            "subject_soul_projection_read",
                            format!("verified private garden document is invalid: {error}"),
                        )
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        records.sort_by_key(|record| std::cmp::Reverse(record.updated_at));
        if limit > 0 {
            records.truncate(limit);
        }
        Ok(records)
    }

    fn read(&self, mounted_subject_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        if mounted_subject_id != self.mounted_subject_id {
            return Err(Error::config(
                "subject_soul_projection_read",
                "private garden read escaped the verified mounted Soul owner",
            ));
        }
        let path = normalize_private_garden_doc_path(doc_path)?;
        self.get_typed(
            "private_garden",
            &private_garden_storage_key(mounted_subject_id, &path),
        )
    }

    fn write(
        &self,
        _mounted_subject_id: &str,
        _doc_path: &str,
        _content: &str,
        _now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        Err(Error::config(
            "subject_soul_projection_read",
            "verified Subject Soul projection store is immutable",
        ))
    }

    fn move_doc(
        &self,
        _mounted_subject_id: &str,
        _from_path: &str,
        _to_path: &str,
        _now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        Err(Error::config(
            "subject_soul_projection_read",
            "verified Subject Soul projection store is immutable",
        ))
    }

    fn delete(&self, _mounted_subject_id: &str, _doc_path: &str) -> Result<bool> {
        Err(Error::config(
            "subject_soul_projection_read",
            "verified Subject Soul projection store is immutable",
        ))
    }
}

pub(super) fn render_governed_subject_soul_summary(
    core: &SelfAuthoredCore,
    origin: bm_core::memory::SubjectSoulRevisionOriginV1,
) -> String {
    let origin = match origin {
        bm_core::memory::SubjectSoulRevisionOriginV1::HumanFoundingCharter => {
            "human founding charter"
        }
        bm_core::memory::SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap => {
            "self-authored bootstrap"
        }
        bm_core::memory::SubjectSoulRevisionOriginV1::SelfGovernedRevision => {
            "self-governed revision"
        }
    };
    let identity_status = if core.identity_anchor.trim().is_empty() {
        "no identity anchor"
    } else {
        "an identity anchor"
    };
    format!(
        "Governed Soul summary: revision {} originates from {}; it carries {}, {} character-tendency commitments, {} constitutional priorities, and {} non-negotiable boundaries. Raw charter text, private evidence, inner-life material, and relationship-source clauses are withheld.",
        core.revision,
        origin,
        identity_status,
        core.character_tendencies.len(),
        core.priority_constitution.len(),
        core.non_negotiables.len(),
    )
}

pub(super) fn effective_subject_soul_projection_selector(
    temporal_operation: crate::MemoryRecallTemporalOperation,
    requested: Option<&SubjectSoulReadSelectorV1>,
) -> Result<Option<SubjectSoulReadSelectorV1>> {
    match (temporal_operation, requested) {
        (crate::MemoryRecallTemporalOperation::Current, None) => {
            Ok(Some(SubjectSoulReadSelectorV1::Current))
        }
        (_, Some(SubjectSoulReadSelectorV1::Exact { .. })) => Ok(requested.cloned()),
        (
            crate::MemoryRecallTemporalOperation::Current,
            Some(SubjectSoulReadSelectorV1::Current),
        ) => Ok(Some(SubjectSoulReadSelectorV1::Current)),
        (crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }, None) => Ok(None),
        (
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. },
            Some(SubjectSoulReadSelectorV1::Current),
        ) => Err(Error::invalid_input(
            "subject_soul_projection_selector",
            "historical projection requires an exact Subject Soul selector",
        )),
    }
}

impl MemoryRuntime {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn replay_harness(&self) -> crate::store::ReplayStoreHarness<'_> {
        crate::store::ReplayStoreHarness::new(
            self.config
                .store_platform
                .as_ref()
                .expect("configured MemoryRuntime always owns its scoped store platform"),
        )
    }

    pub fn builder() -> MemoryRuntimeBuilder {
        MemoryRuntimeBuilder::default()
    }

    pub fn config(&self) -> &MemoryRuntimeConfig {
        &self.config
    }

    pub fn identity(&self) -> &MemoryIdentity {
        &self.config.identity
    }

    pub fn memory_space_id(&self) -> &str {
        &self.config.memory_space_id
    }

    pub fn subject_id(&self) -> &str {
        &self.config.subject_id
    }

    pub fn scoped_runtime(&self) -> &SubjectScopedRuntime {
        &self.config.scoped_runtime
    }

    pub fn subject_registry(&self) -> &SubjectRegistry {
        &self.config.subject_registry
    }

    /// Reads only the operator-safe Subject Soul view for the exact mounted
    /// AgentPersona. Raw Soul material is intentionally not a public SDK read.
    pub fn read_subject_soul(
        &self,
        request: SubjectSoulReadRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulReadOutcomeV1> {
        let operation = SubjectSoulSdkOperation::Read;
        if request.view != SubjectSoulReadViewV1::OperatorSafe {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        if !self.config.privacy_policy.operator_inspection_allowed {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        self.read_verified_subject_soul(request, operation)
            .map(|read| read.outcome)
    }

    /// Exports only lifecycle metadata and digests. Soul body, private evidence,
    /// relationship clauses, and raw revision material never cross this API.
    pub fn export_subject_soul_operator_safe(
        &self,
        selector: SubjectSoulReadSelectorV1,
    ) -> SubjectSoulSdkResult<SubjectSoulOperatorSafeExportV1> {
        let operation = SubjectSoulSdkOperation::Export;
        if !self.config.privacy_policy.export_allowed
            || !self.config.privacy_policy.operator_inspection_allowed
        {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        let target_subject_id = self.config.scoped_runtime.mounted_subject_id.clone();
        let read = self.read_verified_subject_soul(
            SubjectSoulReadRequestV1 {
                target_subject_id,
                selector,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            operation,
        )?;
        let export = match read.outcome {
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
            SubjectSoulReadOutcomeV1::Verified { view } => {
                let mut terminated_generations = read
                    .closure_documents
                    .iter()
                    .filter_map(|(_, value)| {
                        serde_json::from_value::<SubjectSoulGenerationTombstoneV1>(value.clone())
                            .ok()
                    })
                    .filter(|tombstone| {
                        tombstone.memory_space_id == view.memory_space_id
                            && tombstone.subject_id == view.subject_id
                            && tombstone.soul_id == view.soul_id
                    })
                    .map(
                        |tombstone| bm_core::memory::SubjectSoulTerminatedGenerationV1 {
                            generation: tombstone.generation,
                            terminal_revision: tombstone.terminal_revision,
                            terminal_material_digest: tombstone.terminal_material_digest,
                            terminal_action: tombstone.terminal_action,
                            tombstone_digest: tombstone.tombstone_digest,
                            terminated_at: tombstone.terminated_at,
                            current_generation: view.generation,
                            current_state: view.state,
                        },
                    )
                    .collect::<Vec<_>>();
                terminated_generations.sort();
                terminated_generations.dedup();
                SubjectSoulOperatorSafeExportV1 {
                    subject_id: view.subject_id,
                    soul_id: view.soul_id,
                    state: view.state,
                    generation: view.generation,
                    revision: view.revision,
                    material_digest: view.material_digest,
                    origin: view.origin,
                    terminated_generations,
                }
            }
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
        export.validate_contract().map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        Ok(export)
    }

    /// Produces only a Store-verified, relationship-clamped disclosure. Hosts
    /// cannot submit a purportedly safe summary and raw Soul material never
    /// leaves the runtime through this surface.
    pub fn disclose_subject_soul_governed(
        &self,
        request: SubjectSoulGovernedDisclosureRequestV1,
    ) -> SubjectSoulSdkResult<SubjectSoulGovernedDisclosureReportV1> {
        let operation = SubjectSoulSdkOperation::Read;
        if request.relationship_id.trim().is_empty() {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::ContractRejected,
            ));
        }
        let read = self.read_verified_subject_soul(
            SubjectSoulReadRequestV1 {
                target_subject_id: request.target_subject_id,
                selector: request.selector,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            operation,
        )?;
        if read.receipt.state_digest.trim().is_empty() {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            ));
        }
        let soul_material_digest = match &read.outcome {
            SubjectSoulReadOutcomeV1::Verified { view }
                if view.state == SubjectSoulLifecycleStateV1::Active =>
            {
                view.material_digest.clone()
            }
            _ => None,
        };
        let Some((projection, source)) = read
            .relationship_projection(&request.relationship_id)
            .map_err(|error| map_subject_soul_store_failure(operation, error))?
        else {
            return Ok(SubjectSoulGovernedDisclosureReportV1 {
                disposition: SubjectSoulGovernedDisclosureDispositionV1::Refused,
                disclosure_ceiling: bm_core::memory::RelationshipDisclosureCeilingV1::RefusalOnly,
                governed_text: Some(
                    "Disclosure refused: no verified relationship-governance projection."
                        .to_string(),
                ),
                soul_material_digest,
                relationship_source_digest: None,
                immutable_read_state_digest: read.receipt.state_digest,
            });
        };
        self.ensure_relationship_source_membership(
            &source,
            RelationshipSourceSdkOperation::Project,
        )
        .map_err(|error| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                error.disposition,
            )
        })?;
        let mental_privacy_sealed = read
            .closure_documents
            .iter()
            .filter(|((namespace, _), _)| namespace == "mental_privacy")
            .map(|(_, value)| {
                serde_json::from_value::<SubjectSoulOwnedDocumentV1>(value.clone())
                    .map_err(|_| {
                        subject_soul_sdk_error(
                            operation,
                            SubjectSoulLifecycleErrorKey::RepairRequired,
                            SoulGovernanceSdkErrorDisposition::RepairRequired,
                        )
                    })
                    .and_then(|document| {
                        serde_json::from_value::<MentalPrivacyState>(document.body).map_err(|_| {
                            subject_soul_sdk_error(
                                operation,
                                SubjectSoulLifecycleErrorKey::RepairRequired,
                                SoulGovernanceSdkErrorDisposition::RepairRequired,
                            )
                        })
                    })
            })
            .collect::<SubjectSoulSdkResult<Vec<_>>>()?
            .iter()
            .any(|state| {
                state.boundary_persona.posture == bm_core::memory::BoundaryPersonaPosture::Sealed
                    || state.envelopes.values().any(|envelope| {
                        envelope.visibility == bm_core::memory::MentalPrivacyVisibility::Sealed
                    })
            });
        let selected_core = match &read.outcome {
            SubjectSoulReadOutcomeV1::Verified { view }
                if view.state == SubjectSoulLifecycleStateV1::Active =>
            {
                view.runtime_private_core.as_ref().zip(view.origin)
            }
            _ => None,
        };
        let (disposition, governed_text) = match projection.effective_disclosure_ceiling {
            bm_core::memory::RelationshipDisclosureCeilingV1::None
            | bm_core::memory::RelationshipDisclosureCeilingV1::RefusalOnly => (
                SubjectSoulGovernedDisclosureDispositionV1::Refused,
                Some(
                    "Disclosure refused by the verified relationship and mental-privacy ceiling."
                        .to_string(),
                ),
            ),
            _ if mental_privacy_sealed || selected_core.is_none() => (
                SubjectSoulGovernedDisclosureDispositionV1::Refused,
                Some(
                    "Disclosure refused by the verified relationship and mental-privacy ceiling."
                        .to_string(),
                ),
            ),
            bm_core::memory::RelationshipDisclosureCeilingV1::GovernedSummary => (
                SubjectSoulGovernedDisclosureDispositionV1::GovernedSummary,
                selected_core
                    .map(|(core, origin)| render_governed_subject_soul_summary(core, origin)),
            ),
            bm_core::memory::RelationshipDisclosureCeilingV1::FullGovernedDisclosure => (
                SubjectSoulGovernedDisclosureDispositionV1::Rewritten,
                selected_core
                    .map(|(core, origin)| render_governed_subject_soul_summary(core, origin)),
            ),
        };
        Ok(SubjectSoulGovernedDisclosureReportV1 {
            disposition,
            disclosure_ceiling: projection.effective_disclosure_ceiling,
            governed_text,
            soul_material_digest,
            relationship_source_digest: Some(source.content_digest),
            immutable_read_state_digest: read.receipt.state_digest,
        })
    }

    pub(super) fn read_verified_subject_soul(
        &self,
        request: SubjectSoulReadRequestV1,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulVerifiedStoreRead> {
        let soul_id = self.subject_soul_id_for_target(&request.target_subject_id, operation)?;
        request.validate_contract().map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        store
            .read_verified_subject_soul(
                &self.config.memory_space_id,
                &soul_id,
                &request,
                &self.runtime_budget(),
            )
            .map_err(|error| map_subject_soul_store_failure(operation, error))
    }

    pub(super) fn subject_soul_id_for_target(
        &self,
        target_subject_id: &str,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<String> {
        let registry_validation = self.config.subject_registry.validate_contract();
        if !registry_validation.accepted
            || self.config.subject_registry.memory_space_id != self.config.memory_space_id
        {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let Some(target) = self.config.subject_registry.subject(target_subject_id) else {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::SubjectNotFound,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        if target.subject_id != self.config.scoped_runtime.mounted_subject_id {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::TargetNotMounted,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        if target.kind != SubjectKind::AgentPersona
            || target.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::TargetMustBeActiveAgentPersona,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let binding = target.soul_binding.as_ref().ok_or_else(|| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        if binding.owner_subject_id != target.subject_id || binding.soul_id.trim().is_empty() {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            ));
        }
        Ok(binding.soul_id.clone())
    }

    pub(super) fn subject_soul_owner_for_mounted(
        &self,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulOwnerV1> {
        let subject_id = self.config.scoped_runtime.mounted_subject_id.clone();
        let soul_id = self.subject_soul_id_for_target(&subject_id, operation)?;
        Ok(SubjectSoulOwnerV1 {
            memory_space_id: self.config.memory_space_id.clone(),
            subject_id,
            soul_id,
        })
    }

    pub(super) fn ensure_active_human_subject(
        &self,
        subject_id: &str,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<()> {
        let Some(subject) = self.config.subject_registry.subject(subject_id) else {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::SubjectNotFound,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        };
        if subject.kind != SubjectKind::HumanUser
            || subject.lifecycle_state != SubjectLifecycleState::Active
        {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            ));
        }
        Ok(())
    }

    pub(super) fn subject_soul_snapshot_from_read(
        &self,
        read: &SubjectSoulVerifiedStoreRead,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulVerifiedSnapshotV1> {
        let snapshot = SubjectSoulVerifiedSnapshotV1 {
            head: read.head.clone().ok_or_else(|| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
            manifest: read.manifest.clone().ok_or_else(|| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
            current_material: read.selected_material.clone(),
            current_core: read.current_core.clone(),
            current_core_document: read.current_core_document.clone(),
            current_revision_ledger: read.current_ledger.clone(),
            current_revision_ledger_document: read.current_ledger_document.clone(),
        };
        snapshot.validate_contract().map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        Ok(snapshot)
    }

    pub(super) fn admit_subject_soul_lifecycle_authority(
        &self,
        request: &SubjectSoulLifecycleMutationRequestV1,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<(String, MemoryMutationOperationKind)> {
        let target = self.config.scoped_runtime.mounted_subject_id.as_str();
        let graph = &self.config.subject_relationship_graph;
        if !graph
            .validate_against_registry(&self.config.subject_registry)
            .accepted
        {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RegistryRejected,
            ));
        }
        let governs_target = |actor_subject_id: &str| {
            self.config
                .subject_registry
                .subject(actor_subject_id)
                .is_some_and(|subject| {
                    subject.kind == SubjectKind::SystemGovernor
                        && subject.lifecycle_state == SubjectLifecycleState::Active
                })
                && graph.edges.iter().any(|edge| {
                    edge.kind == SubjectRelationshipKind::Governs
                        && edge.from_subject_id == actor_subject_id
                        && edge.to_subject_id == target
                })
        };
        match (&request.action, &request.authority) {
            (
                SubjectSoulLifecycleActionV1::Archive,
                SubjectSoulLifecycleAuthorityV1::SelfGovernance { capability_digest },
            )
            | (
                SubjectSoulLifecycleActionV1::Restore,
                SubjectSoulLifecycleAuthorityV1::SelfGovernance { capability_digest },
            ) if capability_digest == &self.subject_soul_self_governance_capability_digest() => {
                let kind = match request.action {
                    SubjectSoulLifecycleActionV1::Archive => {
                        MemoryMutationOperationKind::SoulArchive
                    }
                    SubjectSoulLifecycleActionV1::Restore => {
                        MemoryMutationOperationKind::SoulRestore
                    }
                    _ => unreachable!("matched archive/restore"),
                };
                Ok((target.to_string(), kind))
            }
            (
                SubjectSoulLifecycleActionV1::Archive,
                SubjectSoulLifecycleAuthorityV1::Maintenance {
                    system_actor_subject_id,
                },
            )
            | (
                SubjectSoulLifecycleActionV1::Restore,
                SubjectSoulLifecycleAuthorityV1::Maintenance {
                    system_actor_subject_id,
                },
            ) if governs_target(system_actor_subject_id) => {
                let kind = match request.action {
                    SubjectSoulLifecycleActionV1::Archive => {
                        MemoryMutationOperationKind::SoulArchive
                    }
                    SubjectSoulLifecycleActionV1::Restore => {
                        MemoryMutationOperationKind::SoulRestore
                    }
                    _ => unreachable!("matched archive/restore"),
                };
                Ok((system_actor_subject_id.clone(), kind))
            }
            (
                SubjectSoulLifecycleActionV1::Reset { .. },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    system_actor_subject_id,
                    human_confirmation,
                },
            )
            | (
                SubjectSoulLifecycleActionV1::Reseed { .. },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    system_actor_subject_id,
                    human_confirmation,
                },
            )
            | (
                SubjectSoulLifecycleActionV1::Delete { .. },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    system_actor_subject_id,
                    human_confirmation,
                },
            ) if governs_target(system_actor_subject_id) => {
                self.ensure_active_human_subject(&human_confirmation.human_subject_id, operation)?;
                let human_is_related = graph.edges.iter().any(|edge| {
                    (edge.from_subject_id == human_confirmation.human_subject_id
                        && edge.to_subject_id == target)
                        || (edge.to_subject_id == human_confirmation.human_subject_id
                            && edge.from_subject_id == target)
                });
                if !human_is_related {
                    return Err(subject_soul_sdk_error(
                        operation,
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
            _ => Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AuthorityDenied,
                SoulGovernanceSdkErrorDisposition::AuthorityRejected,
            )),
        }
    }

    pub(super) fn subject_soul_revision_addresses(
        &self,
        owner: &SubjectSoulOwnerV1,
        generation: u64,
        revision: u64,
        operation: SubjectSoulSdkOperation,
    ) -> SubjectSoulSdkResult<SubjectSoulRevisionAddressBindingsV1> {
        let scope_key =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
        let material_key = subject_soul_revision_material_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            generation,
            revision,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        Ok(SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                physical_key: material_key,
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".to_string(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".to_string(),
                physical_key: scope_key,
            },
        })
    }
}

impl MemoryRuntime {
    /// Provisions the exact mounted AgentPersona Soul. A missing seed is a
    /// typed no-effect and never invents a default personality.
    pub fn provision_subject_soul(
        &self,
        intent: SubjectSoulProvisionIntentV1,
    ) -> SubjectSoulSdkResult<SubjectSoulMutationReportV1> {
        let operation = SubjectSoulSdkOperation::Provision;
        intent.validate_canonical().map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        let owner = self.subject_soul_owner_for_mounted(operation)?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let founding_operation = match &intent {
            SubjectSoulProvisionIntentV1::Unseeded => None,
            SubjectSoulProvisionIntentV1::Founding {
                operation_id,
                human_actor_subject_id,
                ..
            } => {
                self.ensure_active_human_subject(human_actor_subject_id, operation)?;
                let intent_digest = subject_soul_provision_intent_digest_v1(&owner, &intent)
                    .map_err(|error| {
                        subject_soul_sdk_error(
                            operation,
                            error.key,
                            subject_soul_error_disposition(error.key),
                        )
                    })?;
                let identity = MemoryMutationOperationIdentity::new(
                    operation_id,
                    &owner.memory_space_id,
                    &owner.subject_id,
                    human_actor_subject_id,
                    MemoryMutationOperationKind::SoulProvision,
                )
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::OperationConflict,
                        SoulGovernanceSdkErrorDisposition::OperationConflict,
                    )
                })?;
                let runtime_budget = self.runtime_budget();
                if let Some(report) = store
                    .preflight_subject_soul_operation(&identity, &intent_digest, &runtime_budget)
                    .map_err(|error| map_subject_soul_store_failure(operation, error))?
                {
                    return Ok(report);
                }
                Some((identity, intent_digest, runtime_budget))
            }
        };
        let certificate = store.subject_soul_open_closure_certificate();
        if !certificate.proves_zero_artifacts(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
        ) {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::AlreadyInitialized,
                SoulGovernanceSdkErrorDisposition::ExpectedStateConflict,
            ));
        }
        let expected_state = SubjectSoulExpectedStateV1::PristineAbsent {
            closure_certificate_digest: certificate.digest().to_string(),
        };
        let revision_addresses = match &intent {
            SubjectSoulProvisionIntentV1::Unseeded => None,
            SubjectSoulProvisionIntentV1::Founding { .. } => {
                Some(self.subject_soul_revision_addresses(&owner, 1, 1, operation)?)
            }
        };
        let planned_at = self.config.clock.now_secs();
        let plan = plan_subject_soul_provision_v1(
            &owner,
            &intent,
            &expected_state,
            revision_addresses.as_ref(),
            planned_at,
        )
        .map_err(|error| {
            subject_soul_sdk_error(
                operation,
                error.key,
                subject_soul_error_disposition(error.key),
            )
        })?;
        let SubjectSoulProvisionPlanV1::Commit {
            intent_digest,
            head,
            manifest,
            material,
            core,
            core_document,
            revision_ledger,
            revision_ledger_document,
            ..
        } = plan
        else {
            let report = SubjectSoulMutationReportV1 {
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
            };
            report.validate_contract().map_err(|error| {
                subject_soul_sdk_error(
                    operation,
                    error.key,
                    subject_soul_error_disposition(error.key),
                )
            })?;
            return Ok(report);
        };
        let Some((identity, preflight_intent_digest, runtime_budget)) = founding_operation else {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            ));
        };
        if intent_digest != preflight_intent_digest {
            return Err(subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            ));
        }
        let actor_subject_id = identity.actor_subject_id().to_string();
        let operation_plan = StoreMutationOperationPlan::new(
            identity.clone(),
            canonical_mor_intent_digest_from_core_digest(&intent_digest).map_err(|_| {
                subject_soul_sdk_error(
                    operation,
                    SubjectSoulLifecycleErrorKey::RepairRequired,
                    SoulGovernanceSdkErrorDisposition::RepairRequired,
                )
            })?,
            MemoryMutationEffect::Changed,
            5,
            &actor_subject_id,
            planned_at,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let scope_key =
            subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)
                .map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?;
        let event_id = format!("subject-soul-event:{}", identity.storage_key());
        let scope = self.memory_write_transaction_scope();
        let event = MemoryStoreEvent::new(
            &event_id,
            MemoryStoreEventKind::MemoryControl,
            scope.clone(),
            planned_at,
        )
        .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
        .with_record_key(&scope_key)
        .with_content_hash(&head.head_digest)
        .with_payload("state", "active")
        .with_payload("generation", head.generation.to_string())
        .with_payload("revision", head.current_revision.unwrap_or(0).to_string())
        .with_payload("origin", "human_founding_charter");
        let material_key = subject_soul_revision_material_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            material.generation,
            material.revision,
        )
        .map_err(|_| {
            subject_soul_sdk_error(
                operation,
                SubjectSoulLifecycleErrorKey::RepairRequired,
                SoulGovernanceSdkErrorDisposition::RepairRequired,
            )
        })?;
        let puts = [
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                scope_key.clone(),
                serde_json::to_value(head.as_ref()),
            ),
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                scope_key.clone(),
                serde_json::to_value(manifest.as_ref()),
            ),
            (
                SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                material_key.clone(),
                serde_json::to_value(material.as_ref()),
            ),
            (
                core_document.namespace.clone(),
                core_document.physical_key.clone(),
                serde_json::to_value(core_document.as_ref()),
            ),
            (
                revision_ledger_document.namespace.clone(),
                revision_ledger_document.physical_key.clone(),
                serde_json::to_value(revision_ledger_document.as_ref()),
            ),
        ];
        let mut mutations = Vec::with_capacity(6);
        for (namespace, key, value) in puts {
            mutations.push(StoreMutation::PutJson {
                event_kind: MemoryStoreEventKind::MemoryControl,
                plane: namespace.clone(),
                record_key: key.clone(),
                namespace,
                key,
                value: value.map_err(|_| {
                    subject_soul_sdk_error(
                        operation,
                        SubjectSoulLifecycleErrorKey::RepairRequired,
                        SoulGovernanceSdkErrorDisposition::RepairRequired,
                    )
                })?,
            });
        }
        mutations.push(StoreMutation::AppendEvent {
            event: Box::new(event),
        });
        let preconditions = vec![
            StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key,
            },
            StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                key: material_key,
            },
            StoreJsonPrecondition::Absent {
                namespace: core_document.namespace.clone(),
                key: core_document.physical_key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: revision_ledger_document.namespace.clone(),
                key: revision_ledger_document.physical_key.clone(),
            },
        ];
        let batch = StoreMutationBatch {
            transaction_id: operation_plan.transaction_id().to_string(),
            operation: "subject_soul.provision".to_string(),
            scope,
            mutations,
        };
        let store_plan = SubjectSoulStoreMutationPlan::new(
            &intent_digest,
            &intent_digest,
            expected_state,
            SubjectSoulStorePostImage {
                head: *head,
                manifest: *manifest,
                current_material: Some(*material),
                current_core: Some(*core),
                current_core_document: Some(*core_document),
                current_ledger: Some(*revision_ledger),
                current_ledger_document: Some(*revision_ledger_document),
            },
            batch,
            preconditions,
            operation_plan,
        )
        .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        let outcome = store
            .commit_subject_soul_mutation_with_runtime_budget(store_plan, &runtime_budget)
            .map_err(|error| map_subject_soul_store_failure(operation, error))?;
        if outcome.learning_work_enqueued() {
            self.notify_learning_wake_sinks();
        }
        match outcome {
            SubjectSoulStoreMutationOutcome::Committed { result, .. }
            | SubjectSoulStoreMutationOutcome::Replayed { result, .. } => Ok(result),
        }
    }
}
