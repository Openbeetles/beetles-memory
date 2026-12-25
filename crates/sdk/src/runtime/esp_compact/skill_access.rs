use super::{long_term_skill_ops::NS_RSKILL, store::CompactEspStore, MemoryRuntime};
use crate::ops::{
    RuntimeSkillDetailReport, RuntimeSkillDetailRequest, RuntimeSkillEditRequest,
    RuntimeSkillListReport, RuntimeSkillListRequest, RuntimeSkillMutationReport,
    RuntimeSkillRetireRequest, RuntimeSkillSetEnabledRequest, RuntimeSkillSummary,
};
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::ProceduralLearningReadAvailabilityV1;
use bm_core::skills::{
    canonical_runtime_skill_owner_key, runtime_skill_scope_manifest_key, RuntimeSkillAvailability,
    RuntimeSkillLifecycleState, RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillProceduralContent,
};
use bm_core::{Error, Result};

impl MemoryRuntime {
    fn summary_from_rskill(
        locator: RuntimeSkillOwnerLocator,
        rec: &RuntimeSkillOwnerRecord,
    ) -> RuntimeSkillSummary {
        RuntimeSkillSummary {
            locator,
            owner_id: rec.owner_ref.owner_id.clone(),
            title: rec.procedural_content.title.clone(),
            topic: rec.procedural_content.topic.clone(),
            status: format!("{:?}", rec.lifecycle.state).to_ascii_lowercase(),
            enabled: rec.lifecycle.availability == RuntimeSkillAvailability::Enabled,
            quality_score: None,
            use_count: rec.lifecycle.usage_outcome.observation_count,
            validated_success_count: rec.lifecycle.usage_outcome.succeeded_count,
            mismatch_count: rec.lifecycle.usage_outcome.mismatch_count,
            revision_pending: false,
            updated_at: rec.lifecycle.updated_at,
            last_used_at: rec.lifecycle.usage_outcome.last_outcome_at,
        }
    }

    fn skill_prefix(&self, scope: &RuntimeSkillOwningScope) -> Result<String> {
        let subject = self
            .config
            .subject_registry
            .active_ref(&self.config.subject_id)?;
        let incarnation = match scope {
            RuntimeSkillOwningScope::Subject { mounted_subject_id }
                if mounted_subject_id == &self.config.subject_id =>
            {
                subject.incarnation
            }
            RuntimeSkillOwningScope::Subject { .. } => {
                return Err(Error::config_code("runtime_skill", "scope_not_mounted"))
            }
            RuntimeSkillOwningScope::SharedProgram => 0,
        };
        // Hash the typed scope and instance together so the complete owner key fits the ESP key budget.
        let scope_key = runtime_skill_scope_manifest_key(self.memory_space_id(), scope)?;
        let digest = bm_core::compact_runtime::digest::digest_json_parts_hex(&[
            &"bm/esp/skill/1",
            &scope_key,
            &incarnation,
        ])
        .map_err(|err| Error::config("runtime_skill", err.to_string()))?;
        Ok(format!("{digest}:"))
    }

    fn skill_key(&self, locator: &RuntimeSkillOwnerLocator) -> Result<(String, String)> {
        let prefix = self.skill_prefix(locator.owning_scope())?;
        let physical = canonical_runtime_skill_owner_key(
            self.memory_space_id(),
            locator.owning_scope(),
            locator.owner_id(),
        )?;
        let key = format!("{prefix}{physical}");
        Ok((prefix, key))
    }

    fn check_skill_row(
        &self,
        prefix: &str,
        key: &str,
        scope: &RuntimeSkillOwningScope,
        record: &RuntimeSkillOwnerRecord,
    ) -> Result<()> {
        if record.memory_space_id != self.memory_space_id()
            || &record.owning_scope != scope
            || key.strip_prefix(prefix) != Some(record.physical_key.as_str())
            || !record.validate_contract().accepted
        {
            return Err(Error::config_code("runtime_skill", "invalid_skill_binding"));
        }
        Ok(())
    }

    pub(super) fn skill_scopes(&self) -> [RuntimeSkillOwningScope; 2] {
        [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: self.config.subject_id.clone(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ]
    }

    pub(super) fn visible_runtime_skill_count(&self) -> Result<(usize, u64)> {
        self.skill_scopes()
            .iter()
            .try_fold((0usize, 0u64), |(count, excess), scope| {
                let (rows, scope_excess) = self.scope_records(scope)?;
                Ok((count + rows.len(), excess.saturating_add(scope_excess)))
            })
    }

    fn skill_visible(record: &RuntimeSkillOwnerRecord) -> bool {
        match record.owning_scope {
            RuntimeSkillOwningScope::SharedProgram => {
                record.privacy_class.shared_fact_surface_allowed()
            }
            RuntimeSkillOwningScope::Subject { .. } => {
                record.privacy_class.projection_content_allowed()
            }
        }
    }

    #[inline(never)]
    pub(super) fn scope_records_raw_bounded(
        &self,
        scope: &RuntimeSkillOwningScope,
        max_retained: usize,
    ) -> Result<(Vec<Box<RuntimeSkillOwnerRecord>>, u64)> {
        let prefix = self.skill_prefix(scope)?;
        let limit = max_retained.max(1);
        let total = self.config.store.count_namespace(NS_RSKILL, &prefix)?;
        let rows = self
            .config
            .store
            .list_json_prefix_boxed::<RuntimeSkillOwnerRecord>(NS_RSKILL, &prefix, limit)?;
        let mut records = Vec::with_capacity(rows.len());
        for (key, record) in rows {
            self.check_skill_row(&prefix, &key, scope, &record)?;
            records.push(record);
        }
        let excess = total.saturating_sub(records.len()) as u64;
        Ok((records, excess))
    }

    fn scope_records(
        &self,
        scope: &RuntimeSkillOwningScope,
    ) -> Result<(Vec<RuntimeSkillOwnerRecord>, u64)> {
        let limit = self
            .shared_runtime_budget()
            .governed_state_budget
            .max_retained_runtime_skill_owners_per_scope
            .max(1);
        let (rows, excess) = self.scope_records_raw_bounded(scope, limit)?;
        let mut visible = Vec::new();
        for record in rows {
            if Self::skill_visible(&record) {
                visible.push(*record);
            }
        }
        Ok((visible, excess))
    }

    pub fn list_runtime_skills(
        &self,
        request: RuntimeSkillListRequest,
    ) -> Result<RuntimeSkillListReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("inspect.skills", self.capabilities.inspection)?;
        let query = request
            .query
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let mut skills = Vec::new();
        let mut total = 0;
        let mut active = 0;
        let mut disabled = 0;
        let mut scope = request.owning_scope;
        if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &mut scope {
            if mounted_subject_id == self.subject_id() {
                mounted_subject_id.clone_from(&self.config.subject_id);
            }
        }
        let (mut records, excess) = self.scope_records(&scope)?;
        records.compact_sort_by(|a, b| {
            b.lifecycle
                .updated_at
                .cmp(&a.lifecycle.updated_at)
                .then_with(|| a.owner_ref.owner_id.cmp(&b.owner_ref.owner_id))
        });
        for record in records {
            let enabled = record.lifecycle.availability == RuntimeSkillAvailability::Enabled;
            let c = &record.procedural_content;
            if (!request.include_retired
                && record.lifecycle.state == RuntimeSkillLifecycleState::Retired)
                || (!request.include_disabled && !enabled)
                || (!query.is_empty()
                    && ![
                        &record.owner_ref.owner_id,
                        &c.title,
                        &c.topic,
                        &c.summary,
                        &c.procedure,
                    ]
                    .iter()
                    .any(|text| text.to_ascii_lowercase().contains(&query)))
            {
                continue;
            }
            total += 1;
            if !enabled {
                disabled += 1;
            } else if record.lifecycle.state == RuntimeSkillLifecycleState::Active {
                active += 1;
            }
            if skills.len() < request.limit {
                skills.push(Self::summary_from_rskill(
                    RuntimeSkillOwnerLocator::from_record(&record),
                    &record,
                ));
            }
        }
        if excess > 0 {
            return Ok(RuntimeSkillListReport {
                read_availability: ProceduralLearningReadAvailabilityV1::Blocked,
                total: None,
                active: None,
                disabled: None,
                runtime_skills: None,
                skills,
            });
        }
        Ok(RuntimeSkillListReport {
            read_availability: ProceduralLearningReadAvailabilityV1::Ready,
            total: Some(total),
            active: Some(active),
            disabled: Some(disabled),
            runtime_skills: Some(total),
            skills,
        })
    }

    fn skill_record(
        &self,
        locator: &RuntimeSkillOwnerLocator,
    ) -> Result<(String, Box<RuntimeSkillOwnerRecord>)> {
        let (prefix, key) = self.skill_key(locator)?;
        let missing = || Error::not_found("runtime_skill", "runtime skill not found");
        let record = self
            .config
            .store
            .get_json_boxed::<RuntimeSkillOwnerRecord>(NS_RSKILL, &key)?
            .ok_or_else(missing)?;
        self.check_skill_row(&prefix, &key, locator.owning_scope(), &record)?;
        if !Self::skill_visible(&record) || record.owner_revision != locator.owner_revision() {
            return Err(missing());
        }
        Ok((key, record))
    }

    pub fn get_runtime_skill(
        &self,
        request: RuntimeSkillDetailRequest,
    ) -> Result<RuntimeSkillDetailReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("inspect.skills", self.capabilities.inspection)?;
        let (_, rec) = self.skill_record(&request.locator)?;
        let raw_content = bm_core::compact_runtime::json::to_string(&rec.procedural_content)
            .map_err(|e| Error::config("runtime_skill", e.to_string()))?;
        Ok(RuntimeSkillDetailReport {
            summary: Self::summary_from_rskill(request.locator, &rec),
            summary_text: rec.procedural_content.summary,
            procedure_text: rec.procedural_content.procedure,
            raw_content,
            citations: Vec::new(),
            source_chat_id: None,
            lineage: Vec::new(),
            strategy_diffs: Vec::new(),
            last_outcome_note: String::new(),
        })
    }

    fn revise_skill(
        &self,
        locator: RuntimeSkillOwnerLocator,
        operation: &'static str,
        revise: impl FnOnce(&RuntimeSkillOwnerRecord) -> Result<RuntimeSkillOwnerRecord>,
    ) -> Result<RuntimeSkillMutationReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("write.skills", self.capabilities.write)?;
        if matches!(
            locator.owning_scope(),
            RuntimeSkillOwningScope::SharedProgram
        ) {
            return Err(Error::config_code(
                "runtime_skill",
                "shared_program_publication_required",
            ));
        }
        let _guard = self.config.store.transcript_guard()?;
        let (key, current) = self.skill_record(&locator)?;
        let next = revise(&current)?;
        let put = CompactEspStore::put_json_serialized(NS_RSKILL, &key, &next)?;
        self.config
            .store
            .commit_records(&next.content_digest, vec![put], Vec::new())?;
        Ok(RuntimeSkillMutationReport {
            accepted: true,
            changed: true,
            previous_locator: locator,
            current_locator: RuntimeSkillOwnerLocator::from_record(&next),
            owner_id: next.owner_ref.owner_id,
            operation,
            reason: "runtime_skill_revision_created".to_string(),
        })
    }

    pub fn edit_runtime_skill(
        &self,
        request: RuntimeSkillEditRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        if request.edit_reason.trim().is_empty() {
            return Err(Error::config_code("runtime_skill", "edit_reason_required"));
        }
        self.revise_skill(request.locator, "runtime_skill.edit", |record| {
            let next = record.revise_procedural_content(
                RuntimeSkillProceduralContent {
                    title: request.title,
                    topic: request.topic,
                    summary: request.summary,
                    procedure: request.procedure,
                },
                request.observed_at,
            )?;
            let max_lineage = self
                .shared_runtime_budget()
                .governed_state_budget
                .max_runtime_skill_lineage_depth
                .max(1);
            if usize::try_from(next.owner_revision)
                .ok()
                .is_none_or(|depth| depth > max_lineage)
            {
                return Err(Error::config_code(
                    "runtime_skill",
                    "lineage_depth_exceeded",
                ));
            }
            Ok(next)
        })
    }
    pub fn set_runtime_skill_enabled(
        &self,
        request: RuntimeSkillSetEnabledRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        self.revise_skill(request.locator, "runtime_skill.set_enabled", |record| {
            let next = record.revise_availability(
                if request.enabled {
                    RuntimeSkillAvailability::Enabled
                } else {
                    RuntimeSkillAvailability::Disabled
                },
                request.observed_at,
            )?;
            let max_lineage = self
                .shared_runtime_budget()
                .governed_state_budget
                .max_runtime_skill_lineage_depth
                .max(1);
            if request.enabled
                && usize::try_from(next.owner_revision)
                    .ok()
                    .is_none_or(|depth| depth > max_lineage)
            {
                return Err(Error::config_code(
                    "runtime_skill",
                    "lineage_depth_exceeded",
                ));
            }
            Ok(next)
        })
    }

    pub fn retire_runtime_skill(
        &self,
        request: RuntimeSkillRetireRequest,
    ) -> Result<RuntimeSkillMutationReport> {
        self.revise_skill(request.locator, "runtime_skill.retire", |record| {
            record.retire(request.observed_at)
        })
    }
}

#[cfg(test)]
#[path = "skill_access_tests.rs"]
mod tests;
