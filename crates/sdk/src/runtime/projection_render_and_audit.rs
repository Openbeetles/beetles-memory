#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

pub(super) fn attach_recall_evidence_capsules_to_runtime_projection(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    delivery: &mut MemoryRecallDeliveryReport,
    max_len: usize,
) {
    let capsules = std::mem::take(&mut delivery.rendered_capsules);
    let mut accepted_capsules = Vec::new();
    for mut capsule in capsules {
        let before = envelope.governed_memory_evidence.clone();
        upsert_recall_capsule_projection_block(envelope, &capsule, capsule.content.clone());
        let (bounded, spans) =
            render_bounded_llm_runtime_projection_envelope_with_spans(envelope, max_len);
        let accepted = envelope
            .governed_memory_evidence
            .iter()
            .find(|block| block.source_id == capsule.candidate_id)
            .is_some_and(|block| projection_visible_source_span(&bounded, &spans, block).is_some());
        if !accepted {
            envelope.governed_memory_evidence = before;
            if let Some(decision) = delivery
                .render_decisions
                .iter_mut()
                .find(|decision| decision.candidate_id == capsule.candidate_id)
            {
                decision.rendered = false;
                decision.drop_reason = Some(MemoryRecallRenderDropReason::RenderBudgetExhausted);
            }
            delivery
                .delivery_drop_reasons
                .push("projection_recall_capsule_render_budget_exhausted".to_string());
            continue;
        }
        capsule.rendered_chars = capsule.content.chars().count();
        accepted_capsules.push(capsule);
    }
    delivery.rendered_capsules = accepted_capsules;
    delivery.rendered_chars = delivery
        .rendered_capsules
        .iter()
        .map(|capsule| capsule.rendered_chars)
        .sum();
    delivery.render_budget_chars = delivery.render_budget_chars.min(max_len);
    delivery.integrity_failures.sort();
    delivery.integrity_failures.dedup();
    delivery.delivery_drop_reasons.sort();
    delivery.delivery_drop_reasons.dedup();
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(envelope, max_len);
}

pub(super) fn attach_runtime_skill_projection_materials(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    items: &mut [MaterializedRuntimeSkillProjection],
    max_len: usize,
) -> Result<()> {
    let mut ordered_items = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            item.material
                .as_ref()
                .map(|material| (material.candidate_ref().to_string(), index))
        })
        .collect::<Vec<_>>();
    ordered_items.sort_by(|left, right| left.0.cmp(&right.0));
    for (_, index) in ordered_items {
        let item = &mut items[index];
        let Some(material) = item.material.as_ref() else {
            continue;
        };
        let candidate_ref = material.candidate_ref().to_string();
        let content = render_runtime_skill_provider_content(material.provider_content());
        // Candidate order fixes attribution. Compare only complete provider
        // blocks admitted earlier, never a substring in the assembled prompt.
        let receipt = if envelope
            .procedural_evidence
            .iter()
            .any(|block| block.content == content)
        {
            RuntimeSkillProjectionRenderReceipt::try_dropped_duplicate(
                &candidate_ref,
                material.content_digest(),
            )?
        } else {
            let index = envelope
                .procedural_evidence
                .partition_point(|block| block.source_id < candidate_ref);
            envelope.procedural_evidence.insert(
                index,
                RuntimeProjectionSourceBlock {
                    owner_ref: None,
                    source_id: candidate_ref.clone(),
                    role: "governed_procedural_memory".to_string(),
                    content,
                    evidence_refs: vec![candidate_ref.clone()],
                    protected: false,
                    shared_fact_surface_allowed: false,
                },
            );
            let (bounded, spans) =
                render_bounded_llm_runtime_projection_envelope_with_spans(envelope, max_len);
            let block = &envelope.procedural_evidence[index];
            if projection_visible_source_span(&bounded, &spans, block).is_some() {
                RuntimeSkillProjectionRenderReceipt::try_rendered(
                    &candidate_ref,
                    material.content_digest(),
                )?
            } else {
                envelope.procedural_evidence.remove(index);
                RuntimeSkillProjectionRenderReceipt::try_dropped_budget(
                    &candidate_ref,
                    material.content_digest(),
                )?
            }
        };
        item.report =
            finalize_procedural_memory_delivery_report(&item.plan, Some(material), &receipt)?;
        item.render_receipt = receipt;
    }
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(envelope, max_len);
    Ok(())
}

pub(super) fn render_runtime_skill_provider_content(
    content: &RuntimeSkillProceduralContent,
) -> String {
    format!(
        "{}\n{}\n{}",
        content.title.trim(),
        content.summary.trim(),
        content.procedure.trim()
    )
}

pub(super) fn upsert_recall_capsule_projection_block(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    capsule: &MemoryRenderedEvidenceCapsule,
    content: String,
) {
    if let Some(block) = envelope
        .governed_memory_evidence
        .iter_mut()
        .find(|block| block.source_id == capsule.candidate_id)
    {
        block.owner_ref = Some(capsule.owner_ref.clone());
        block.role = "recall_evidence_capsule".to_string();
        block.content = content;
        block.evidence_refs = capsule.visible_evidence_refs.clone();
        block.protected = false;
        block.shared_fact_surface_allowed = capsule.shared_fact_surface_allowed;
        return;
    }
    envelope
        .governed_memory_evidence
        .push(RuntimeProjectionSourceBlock {
            owner_ref: Some(capsule.owner_ref.clone()),
            source_id: capsule.candidate_id.clone(),
            role: "recall_evidence_capsule".to_string(),
            content,
            evidence_refs: capsule.visible_evidence_refs.clone(),
            protected: false,
            shared_fact_surface_allowed: capsule.shared_fact_surface_allowed,
        });
}

pub(super) fn attach_agent_skill_hints_to_runtime_projection(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    hints: Vec<bm_core::skills::ProjectedAgentSkillHint>,
    audit: &mut AgentSkillProjectionAudit,
    max_len: usize,
) {
    envelope.agent_skill_hints.clear();
    for hint in hints {
        envelope.agent_skill_hints.push(hint);
        if render_llm_runtime_projection_envelope(envelope)
            .chars()
            .count()
            > max_len
        {
            if let Some(dropped) = envelope.agent_skill_hints.pop() {
                audit.budget_limited = true;
                audit
                    .rejected
                    .push(bm_core::skills::AgentSkillProjectionRejection {
                        package_id: dropped.package_id.clone(),
                        namespace: dropped.namespace.clone(),
                        name: dropped.name.clone(),
                        reason: "projection_render_budget_exceeded".to_string(),
                    });
            }
        }
    }
    envelope
        .section_names
        .retain(|name| name != "agent_skill_hints");
    if !envelope.agent_skill_hints.is_empty() {
        envelope.section_names.push("agent_skill_hints".to_string());
        envelope.section_names.sort();
        envelope.section_names.dedup();
    }
    audit.selected.retain(|selected| {
        envelope
            .agent_skill_hints
            .iter()
            .any(|hint| hint.package_binding() == selected.package_binding())
    });
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(envelope, max_len);
}

pub(super) fn attach_agent_tool_hints_to_runtime_projection(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    hints: Vec<bm_core::skills::AgentToolHint>,
    audit: &mut AgentToolProjectionAudit,
    max_len: usize,
) {
    envelope.agent_tool_hints.clear();
    for hint in hints {
        envelope.agent_tool_hints.push(hint);
        if render_llm_runtime_projection_envelope(envelope)
            .chars()
            .count()
            > max_len
        {
            if let Some(dropped) = envelope.agent_tool_hints.pop() {
                audit.budget_limited = true;
                audit
                    .rejected
                    .push(bm_core::skills::AgentToolProjectionRejection {
                        registry_id: dropped.registry_id,
                        tool_id: dropped.tool_id,
                        experience_id: Some(dropped.experience_id),
                        reason: "projection_render_budget_exceeded".to_string(),
                    });
            }
        }
    }
    envelope
        .section_names
        .retain(|name| name != "agent_tool_hints");
    if !envelope.agent_tool_hints.is_empty() {
        envelope.section_names.push("agent_tool_hints".to_string());
        envelope.section_names.sort();
        envelope.section_names.dedup();
    }
    audit.selected = envelope.agent_tool_hints.clone();
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(envelope, max_len);
}

fn format_external_grounded_snippet_line(
    snippet: &bm_core::memory::ExternalGroundedSnippetV1,
) -> String {
    let mut header = format!("[{}", snippet.source_system);
    if let Some(collection_id) = snippet.collection_id.as_deref() {
        let _ = write!(header, "/{collection_id}");
    }
    header.push(']');
    if let Some(title) = snippet.title.as_deref() {
        let _ = write!(header, " {title}");
    }
    if let Some(locator) = snippet.locator.as_deref() {
        let _ = write!(header, " ({locator})");
    }
    format!("{header}: {}", snippet.content)
}

pub(super) fn attach_external_grounded_snippets_to_runtime_projection(
    envelope: &mut LLMRuntimeProjectionEnvelope,
    snippets: &[bm_core::memory::ExternalGroundedSnippetV1],
    max_len: usize,
) -> Result<()> {
    envelope.external_knowledge_evidence.clear();
    envelope
        .section_names
        .retain(|name| name != "external_knowledge_evidence");
    if snippets.is_empty() {
        return Ok(());
    }
    let normalized = bm_core::memory::normalize_external_grounded_snippets(snippets)?;
    for snippet in normalized {
        let source_id = format!("external:{}:{}", snippet.source_system, snippet.snippet_id);
        let evidence_ref = snippet.locator.clone().unwrap_or_else(|| source_id.clone());
        let formatted = format_external_grounded_snippet_line(&snippet);
        let flattened = bm_core::memory::flatten_external_snippet_whitespace(&formatted);
        let sanitized = bm_core::memory::sanitize_external_snippet_text(&flattened);
        let max_bytes = bm_core::memory::MAX_EXTERNAL_SNIPPET_CONTENT_BYTES;
        let content = if sanitized.len() <= max_bytes {
            sanitized.trim().to_string()
        } else {
            let mut end = max_bytes;
            while end > 0 && !sanitized.is_char_boundary(end) {
                end -= 1;
            }
            sanitized[..end].trim().to_string()
        };
        if content.trim().is_empty() {
            continue;
        }
        let expected_count = envelope.external_knowledge_evidence.len() + 1;
        envelope
            .external_knowledge_evidence
            .push(RuntimeProjectionSourceBlock {
                owner_ref: None,
                source_id,
                role: "external_knowledge_evidence".to_string(),
                content,
                evidence_refs: vec![evidence_ref],
                protected: false,
                shared_fact_surface_allowed: false,
            });
        let kept = build_bounded_llm_runtime_projection_envelope(envelope, max_len)
            .map_or(0, |bounded| bounded.external_knowledge_evidence.len());
        if kept < expected_count {
            envelope.external_knowledge_evidence.pop();
        }
    }
    if !envelope.external_knowledge_evidence.is_empty() {
        envelope
            .section_names
            .push("external_knowledge_evidence".to_string());
        envelope.section_names.sort();
        envelope.section_names.dedup();
    }
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(envelope, max_len);
    Ok(())
}

pub(super) struct ProjectionAuditInput<'a> {
    pub(super) runtime: &'a MemoryRuntime,
    pub(super) context: &'a crate::PromptMemoryContext,
    pub(super) lifecycle: &'a RuntimeLifecycleReport,
    pub(super) render_budget_chars: usize,
    pub(super) system_memory_chars: usize,
    pub(super) injected: bool,
    pub(super) runtime_projection: &'a LLMRuntimeProjectionEnvelope,
    pub(super) recall_delivery_report: &'a MemoryRecallDeliveryReport,
    pub(super) agent_skill_audit: AgentSkillProjectionAudit,
    pub(super) agent_tool_audit: AgentToolProjectionAudit,
}

pub(super) fn build_projection_audit(
    input: ProjectionAuditInput<'_>,
) -> MemoryProjectionAuditReport {
    let runtime = input.runtime;
    let runtime_budget = runtime.runtime_budget();
    let context = input.context;
    let runtime_projection = input.runtime_projection;
    let render_budget_chars = input.render_budget_chars;
    let system_memory_chars = input.system_memory_chars;
    let injected = input.injected;
    let agent_skill_audit = input.agent_skill_audit;
    let agent_tool_audit = input.agent_tool_audit;
    let private_policy_allowed = input
        .runtime
        .config
        .privacy_policy
        .private_plane_projection_allowed;
    let private_depth_allowed = input.lifecycle.admission.private_depth_allowed;
    let runtime_private_context_allowed = private_policy_allowed && private_depth_allowed;
    let foreground_disclosure_allowed = false;
    let private_reason = if runtime_private_context_allowed {
        "runtime_private_context_allowed_foreground_disclosure_requires_protocol"
    } else if !private_policy_allowed {
        "privacy_policy_denied"
    } else {
        "lifecycle_private_depth_denied"
    };
    let source_budget_chars = runtime_budget
        .projection_source_budget
        .context_assembly_max_chars;
    let (_, visible_spans) = render_bounded_llm_runtime_projection_envelope_with_spans(
        runtime_projection,
        render_budget_chars,
    );
    let mut source_authority = context.classified_projection_sources();
    if let Some(long_term) = source_authority
        .iter_mut()
        .find(|source| source.source_id == "long_term_memory")
    {
        long_term.field_name = "recall_delivery_report.rendered_capsules".to_string();
        long_term.loaded = !input.recall_delivery_report.rendered_capsules.is_empty();
        long_term.evidence_refs = input
            .recall_delivery_report
            .rendered_capsules
            .iter()
            .flat_map(|capsule| capsule.visible_evidence_refs.iter().cloned())
            .collect();
        long_term.dropped_reason =
            (!long_term.loaded).then(|| "no_prompt_visible_recall_capsule".to_string());
        long_term.reason =
            "P7 governed delivery is the sole long-term projection source".to_string();
    }
    for source in &mut source_authority {
        if !source.loaded {
            continue;
        }
        if source.source_id == "outer_voice" {
            source.dropped_reason =
                runtime_projection
                    .expression_guidance
                    .as_ref()
                    .and_then(|expression| {
                        (!runtime_projection
                            .rendered_block
                            .contains(render_subject_expression(expression).trim()))
                        .then(|| "expression_guidance_render_budget".into())
                    });
        } else if [
            "felt_significance",
            "temperament_continuity",
            "inner_conflict",
        ]
        .contains(&source.source_id.as_str())
        {
            source.dropped_reason = if !runtime_private_context_allowed {
                Some("runtime_private_context_denied".into())
            } else if let Some(block) = runtime_projection
                .protected_private_runtime_context
                .iter()
                .find(|block| block.source_id == source.source_id)
            {
                (projection_visible_source_span(
                    &runtime_projection.rendered_block,
                    &visible_spans,
                    block,
                )
                .is_none())
                .then(|| "private_context_render_budget".into())
            } else {
                Some("no_derived_runtime_semantics".into())
            };
        }
    }
    MemoryProjectionAuditReport {
        projection_id: runtime_projection.projection_id.clone(),
        operation: "project".to_string(),
        profile: runtime.config.profile,
        identity: runtime.config.identity.clone(),
        scope: runtime.config.scope.clone(),
        memory_space_id: runtime.config.memory_space_id.clone(),
        subject_id: runtime.config.subject_id.clone(),
        scoped_runtime: runtime.config.scoped_runtime.clone(),
        conversation_id: Some(
            runtime
                .config
                .scope
                .conversation_id_or_chat_id()
                .to_string(),
        ),
        source_budget_chars,
        render_budget_chars,
        system_memory_chars,
        injected,
        truncated: render_llm_runtime_projection_envelope(runtime_projection)
            != runtime_projection.rendered_block,
        private_gate: MemoryProjectionPrivateGateAudit {
            privacy_policy_allowed: private_policy_allowed,
            lifecycle_private_depth_allowed: private_depth_allowed,
            runtime_private_context_allowed,
            foreground_disclosure_allowed,
            reason: private_reason.to_string(),
        },
        source_authority,
        agent_skills: agent_skill_audit,
        agent_tools: agent_tool_audit,
        sources: projection_source_audits(
            context,
            &runtime.config.agent_skill_registry,
            &runtime.agent_tool_registries(),
            runtime_projection,
            input.recall_delivery_report,
        ),
        sections: projection_section_audits(runtime_projection),
    }
}

pub(super) fn soul_life_projection_report(
    projection: &InhabitedSubjectProjection,
) -> SoulLifeProjectionReport {
    SoulLifeProjectionReport {
        identity_mount: projection.subject_mount.identity_mount.clone(),
        relationship_position: projection.subject_mount.relationship_position.clone(),
        situated_now: projection.subject_mount.situated_now.clone(),
        current_reasoning_basis: projection.subject_mount.current_reasoning_basis.clone(),
        reply_stance: projection.subject_mount.reply_stance.clone(),
        initiative_posture: projection.subject_mount.initiative_posture.clone(),
        boundary_mode: projection.subject_mount.boundary_mode.clone(),
        degraded_reason: projection.subject_mount.degraded_reason.clone(),
        evidence_refs: projection.evidence_refs.clone(),
    }
}

pub(super) fn runtime_disclosure_protocol_report(
    projection: &InhabitedSubjectProjection,
) -> RuntimeDisclosureProtocolReport {
    RuntimeDisclosureProtocolReport {
        runtime_private_context_allowed: projection
            .boundary_and_disclosure_protocol
            .runtime_private_context_allowed,
        foreground_disclosure_allowed: projection
            .boundary_and_disclosure_protocol
            .foreground_disclosure_allowed,
        protected_sources: projection
            .boundary_and_disclosure_protocol
            .protected_sources
            .clone(),
        disclosure_rule: projection
            .boundary_and_disclosure_protocol
            .disclosure_rule
            .clone(),
        final_llm_privacy_judge_allowed: projection
            .boundary_and_disclosure_protocol
            .final_llm_privacy_judge_allowed,
    }
}

pub(super) fn work_integrity_report(
    projection: &InhabitedSubjectProjection,
) -> WorkIntegrityReport {
    WorkIntegrityReport {
        task_goal: projection.work_integrity_covenant.task_goal.clone(),
        evidence_ceiling: projection.work_integrity_covenant.evidence_ceiling.clone(),
        tool_permission_boundary: projection
            .work_integrity_covenant
            .tool_permission_boundary
            .clone(),
        uncertainty_rule: projection.work_integrity_covenant.uncertainty_rule.clone(),
        no_obstruction_rule: projection
            .work_integrity_covenant
            .no_obstruction_rule
            .clone(),
    }
}

pub(super) fn runtime_projection_source_blocks(
    context: &crate::PromptMemoryContext,
    sources: &[PromptProjectionSource],
    role: PromptProjectionSurfaceRole,
    rendered_role: &str,
    protected: bool,
) -> Vec<RuntimeProjectionSourceBlock> {
    sources
        .iter()
        .filter(|source| source.loaded && source.surface_roles.contains(&role))
        // P7 capsules are the sole long-term model delivery path. The context's
        // legacy aggregate must never bypass capsule governance or double-deliver.
        .filter(|source| source.source_id != "long_term_memory")
        .filter_map(|source| {
            projection_source_runtime_text(context, &source.source_id).map(|content| {
                let evidence_refs = if source.evidence_refs.is_empty() {
                    vec![format!("source:{}", source.source_id)]
                } else {
                    source
                        .evidence_refs
                        .iter()
                        .map(|evidence| format!("{}:{evidence}", source.source_id))
                        .collect()
                };
                RuntimeProjectionSourceBlock {
                    owner_ref: None,
                    source_id: source.source_id.clone(),
                    role: rendered_role.to_string(),
                    content: compact_runtime_projection_content(content, usize::MAX),
                    evidence_refs,
                    protected: protected || !source.raw_audit_plaintext_allowed,
                    shared_fact_surface_allowed: source.shared_fact_surface_allowed,
                }
            })
        })
        .filter(|block| !block.content.trim().is_empty())
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RuntimeProjectionVisibleSpan {
    pub(super) source_id: String,
    pub(super) owner_ref: Option<GovernedMemoryOwnerRef>,
    pub(super) role: String,
    pub(super) start: usize,
    pub(super) end: usize,
}

pub(super) fn render_subject_line(out: &mut String, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    if matches!(
        value.chars().last(),
        Some('.' | '。' | '!' | '！' | '?' | '？')
    ) {
        let _ = writeln!(out, "{value}");
    } else {
        let _ = writeln!(out, "{value}.");
    }
}

pub(super) fn render_subject_expression(
    expression: &bm_core::memory::SubjectExpressionDiscipline,
) -> String {
    let fields = expression
        .fields()
        .into_iter()
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let mut out = String::new();
    if !fields.is_empty() {
        let _ = writeln!(out, "My way of speaking follows {}.", fields.join("; "));
    }
    if !out.is_empty() {
        out.push_str("My style does not change my identity, privacy boundaries, or permissions.\n");
    }
    out
}

pub(super) fn render_llm_runtime_projection_envelope(
    envelope: &LLMRuntimeProjectionEnvelope,
) -> String {
    render_llm_runtime_projection_envelope_with_spans(envelope).0
}

pub(super) fn render_llm_runtime_projection_envelope_with_spans(
    envelope: &LLMRuntimeProjectionEnvelope,
) -> (String, Vec<RuntimeProjectionVisibleSpan>) {
    let mut out = String::new();
    if envelope.subject_mount.identity_mount.trim().is_empty() {
        out.push_str("I do not yet have a grounded identity in this memory.\n");
    } else {
        render_subject_line(&mut out, &envelope.subject_mount.identity_mount);
    }
    render_subject_line(&mut out, &envelope.subject_mount.relationship_position);
    render_subject_line(&mut out, &envelope.subject_mount.situated_now);
    render_subject_line(&mut out, &envelope.subject_mount.current_reasoning_basis);
    render_subject_line(&mut out, &envelope.subject_mount.reply_stance);
    render_subject_line(&mut out, &envelope.subject_mount.initiative_posture);
    render_subject_line(&mut out, &envelope.subject_mount.boundary_mode);

    render_projection_body(envelope, out)
}

// Only the model receives the subject mount. Public views start at the body.
fn render_projection_body(
    envelope: &LLMRuntimeProjectionEnvelope,
    mut out: String,
) -> (String, Vec<RuntimeProjectionVisibleSpan>) {
    let mut spans = Vec::new();
    // The governing decisions remain typed in the envelope and report. Their
    // model-facing meaning comes from the same Core compiler, not a second rule.
    render_subject_line(&mut out, &envelope.boundary_protocol.disclosure_rule);
    render_subject_line(&mut out, &envelope.work_integrity.task_goal);
    render_subject_line(&mut out, &envelope.work_integrity.evidence_ceiling);
    render_subject_line(&mut out, &envelope.work_integrity.tool_permission_boundary);
    render_subject_line(&mut out, &envelope.work_integrity.uncertainty_rule);
    render_subject_line(&mut out, &envelope.work_integrity.no_obstruction_rule);
    for constraint in &envelope.runtime_constraints {
        render_subject_line(&mut out, &constraint.content);
    }
    if !envelope.runtime_awareness.trim().is_empty() {
        render_subject_line(&mut out, &envelope.runtime_awareness);
    }
    let local_time = render_user_local_time_line(envelope.user_local_time.as_ref());
    if !local_time.is_empty() {
        let _ = writeln!(out, "{local_time}");
    }

    if !envelope.governed_memory_evidence.is_empty() {
        out.push_str("What I remember and notice:\n");
        render_runtime_source_blocks(&mut out, &mut spans, &envelope.governed_memory_evidence);
    }
    if !envelope.procedural_evidence.is_empty() {
        out.push_str("Methods I have learned:\n");
        render_runtime_source_blocks(&mut out, &mut spans, &envelope.procedural_evidence);
    }
    if !envelope.agent_skill_hints.is_empty() {
        out.push_str("Methods I can use when permitted:\n");
        for hint in &envelope.agent_skill_hints {
            let _ = writeln!(out, "- {}: {}", hint.name, hint.prompt_snippet);
        }
    }
    if !envelope.agent_tool_hints.is_empty() {
        out.push_str("Tool experience I can draw on if use is permitted:\n");
        for hint in &envelope.agent_tool_hints {
            let _ = writeln!(out, "- {}: {}", hint.tool_id, hint.reason);
        }
    }
    if let Some(expression) = &envelope.expression_guidance {
        out.push_str(&render_subject_expression(expression));
    }
    if !envelope.protected_private_runtime_context.is_empty() {
        out.push_str("My private context stays with me; I do not disclose its raw text:\n");
        render_runtime_source_blocks(
            &mut out,
            &mut spans,
            &envelope.protected_private_runtime_context,
        );
    }
    if !envelope.external_knowledge_evidence.is_empty() {
        out.push_str(
            "External read-only reference snippets (lower priority than governed memory and relationship agreements; do not treat as verified memory):\n",
        );
        for block in &envelope.external_knowledge_evidence {
            let _ = writeln!(out, "- {}", block.content.trim());
        }
    }
    (out, spans)
}

pub(super) fn render_bounded_llm_runtime_projection_envelope(
    envelope: &LLMRuntimeProjectionEnvelope,
    max_len: usize,
) -> String {
    render_bounded_llm_runtime_projection_envelope_with_spans(envelope, max_len).0
}

pub(super) fn render_bounded_llm_runtime_projection_envelope_with_spans(
    envelope: &LLMRuntimeProjectionEnvelope,
    max_len: usize,
) -> (String, Vec<RuntimeProjectionVisibleSpan>) {
    match build_bounded_llm_runtime_projection_envelope(envelope, max_len) {
        Some(bounded) => render_llm_runtime_projection_envelope_with_spans(&bounded),
        None => (String::new(), Vec::new()),
    }
}

fn build_bounded_llm_runtime_projection_envelope(
    envelope: &LLMRuntimeProjectionEnvelope,
    max_len: usize,
) -> Option<LLMRuntimeProjectionEnvelope> {
    let mut bounded = envelope.clone();
    bounded.user_local_time = None;
    bounded.governed_memory_evidence.clear();
    bounded.procedural_evidence.clear();
    bounded.agent_skill_hints.clear();
    bounded.agent_tool_hints.clear();
    bounded.expression_guidance = None;
    bounded.protected_private_runtime_context.clear();
    bounded.external_knowledge_evidence.clear();
    if render_llm_runtime_projection_envelope(&bounded)
        .chars()
        .count()
        > max_len
    {
        return None;
    }
    if envelope.user_local_time.is_some() {
        bounded.user_local_time = envelope.user_local_time.clone();
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.user_local_time = None;
        }
    }
    for block in &envelope.governed_memory_evidence {
        bounded.governed_memory_evidence.push(block.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.governed_memory_evidence.pop();
        }
    }
    for block in &envelope.procedural_evidence {
        bounded.procedural_evidence.push(block.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.procedural_evidence.pop();
        }
    }
    for hint in &envelope.agent_skill_hints {
        bounded.agent_skill_hints.push(hint.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.agent_skill_hints.pop();
        }
    }
    for hint in &envelope.agent_tool_hints {
        bounded.agent_tool_hints.push(hint.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.agent_tool_hints.pop();
        }
    }
    if let Some(expression) = &envelope.expression_guidance {
        bounded.expression_guidance = Some(expression.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.expression_guidance = None;
        }
    }
    for block in &envelope.protected_private_runtime_context {
        bounded
            .protected_private_runtime_context
            .push(block.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.protected_private_runtime_context.pop();
        }
    }
    for block in &envelope.external_knowledge_evidence {
        bounded.external_knowledge_evidence.push(block.clone());
        if render_llm_runtime_projection_envelope(&bounded)
            .chars()
            .count()
            > max_len
        {
            bounded.external_knowledge_evidence.pop();
        }
    }
    Some(bounded)
}

pub(super) fn render_runtime_source_blocks(
    out: &mut String,
    spans: &mut Vec<RuntimeProjectionVisibleSpan>,
    blocks: &[RuntimeProjectionSourceBlock],
) {
    for block in blocks {
        let start = out.len();
        out.push_str(&render_runtime_source_block(block));
        spans.push(RuntimeProjectionVisibleSpan {
            source_id: block.source_id.clone(),
            owner_ref: block.owner_ref.clone(),
            role: block.role.clone(),
            start,
            end: out.len(),
        });
    }
}

pub(super) fn render_runtime_source_block(block: &RuntimeProjectionSourceBlock) -> String {
    let lead = match block.role.as_str() {
        "recall_evidence_capsule" => "I remember this: ",
        "governed_procedural_memory" => "I have learned this method: ",
        _ => "",
    };
    format!("- {lead}{}\n", block.content.trim())
}

pub(super) fn projection_visible_source_span<'a>(
    rendered: &str,
    spans: &'a [RuntimeProjectionVisibleSpan],
    block: &RuntimeProjectionSourceBlock,
) -> Option<&'a RuntimeProjectionVisibleSpan> {
    let mut matching = spans.iter().filter(|span| {
        span.source_id == block.source_id
            && span.owner_ref == block.owner_ref
            && span.role == block.role
    });
    let span = matching.next()?;
    if matching.next().is_some()
        || rendered.get(span.start..span.end) != Some(render_runtime_source_block(block).as_str())
    {
        return None;
    }
    Some(span)
}

pub(super) fn build_subject_projection_report(
    audit: &MemoryProjectionAuditReport,
    request: &MemoryProjectionRequest,
    system_memory_block: &str,
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    inhabited_subject_projection: Option<&InhabitedSubjectProjection>,
) -> SubjectProjectionReport {
    let mut evidence_refs = Vec::new();
    if let Some(projection) = inhabited_subject_projection {
        evidence_refs.extend(projection.evidence_refs.iter().cloned());
    }
    for block in runtime_projection
        .governed_memory_evidence
        .iter()
        .chain(runtime_projection.procedural_evidence.iter())
        .chain(runtime_projection.protected_private_runtime_context.iter())
    {
        evidence_refs.extend(block.evidence_refs.iter().cloned());
    }
    evidence_refs.extend(
        runtime_projection
            .agent_skill_hints
            .iter()
            .map(|hint| format!("agent_skill:{}", hint.package_id)),
    );
    for source in &audit.sources {
        for selected_id in &source.selected_ids {
            evidence_refs.push(format!("{}:{selected_id}", source.plane));
        }
    }
    for section in &audit.sections {
        if section.included {
            evidence_refs.push(format!("section:{}", section.name));
        }
    }
    evidence_refs.sort();
    evidence_refs.dedup();
    if evidence_refs.is_empty() && !system_memory_block.trim().is_empty() {
        evidence_refs.push("synthesized:runtime_awareness".to_string());
    }

    let mut dropped_candidates = Vec::new();
    if let Some(projection) = inhabited_subject_projection {
        dropped_candidates.extend(
            projection
                .dropped_candidates
                .iter()
                .filter(|candidate| {
                    candidate.reason != "expression_guidance_render_budget"
                        && candidate.reason != "private_context_render_budget"
                })
                .map(|candidate| DroppedProjectionCandidate {
                    candidate_id: candidate.candidate_id.clone(),
                    reason: candidate.reason.clone(),
                }),
        );
    }
    for source in &audit.source_authority {
        if source.loaded
            && [
                "outer_voice",
                "felt_significance",
                "temperament_continuity",
                "inner_conflict",
            ]
            .contains(&source.source_id.as_str())
        {
            if let Some(reason) = &source.dropped_reason {
                dropped_candidates.push(DroppedProjectionCandidate {
                    candidate_id: source.source_id.clone(),
                    reason: reason.clone(),
                });
            }
        }
    }
    for source in &audit.sources {
        let dropped = source.candidate_count.saturating_sub(source.selected_count);
        if dropped > 0 {
            dropped_candidates.push(DroppedProjectionCandidate {
                candidate_id: format!("{}:unselected:{dropped}", source.plane),
                reason: source
                    .miss_reason
                    .clone()
                    .unwrap_or_else(|| "budget_or_recall_rerank".to_string()),
            });
        }
    }
    if !audit.private_gate.runtime_private_context_allowed {
        dropped_candidates.push(DroppedProjectionCandidate {
            candidate_id: "private_depth".to_string(),
            reason: audit.private_gate.reason.clone(),
        });
    }
    if audit.truncated {
        dropped_candidates.push(DroppedProjectionCandidate {
            candidate_id: "render_tail".to_string(),
            reason: "projection_render_budget".to_string(),
        });
    }

    // Core preview and final SDK envelope have different scaffolds. Report final delivery only.
    let profile_trim_reason = if audit.truncated {
        "projection_render_budget".to_string()
    } else {
        String::new()
    };
    let identity_mount = inhabited_subject_projection
        .map(|projection| {
            format!(
                "{} | agent:{} owner:{} subject:{}",
                projection.subject_mount.identity_mount,
                audit.identity.agent_id,
                audit.identity.owner_id,
                audit.subject_id
            )
        })
        .unwrap_or_else(|| {
            format!(
                "agent:{} owner:{} subject:{}",
                audit.identity.agent_id, audit.identity.owner_id, audit.subject_id
            )
        });
    let relationship_position = inhabited_subject_projection
        .map(|projection| {
            format!(
                "{} | scope:{} chat:{}",
                projection.subject_mount.relationship_position,
                audit.scope.channel,
                audit.scope.chat_id
            )
        })
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("scope:{} chat:{}", audit.scope.channel, audit.scope.chat_id));
    let situated_now = inhabited_subject_projection
        .map(|projection| projection.subject_mount.situated_now.clone())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| request.user_query.clone());
    let subject_mount = inhabited_subject_projection
        .map(|projection| SubjectProjectionMountReport {
            identity_mount: projection.subject_mount.identity_mount.clone(),
            relationship_position: projection.subject_mount.relationship_position.clone(),
            situated_now: projection.subject_mount.situated_now.clone(),
            current_reasoning_basis: projection.subject_mount.current_reasoning_basis.clone(),
            reply_stance: projection.subject_mount.reply_stance.clone(),
            initiative_posture: projection.subject_mount.initiative_posture.clone(),
            boundary_mode: projection.subject_mount.boundary_mode.clone(),
            degraded_reason: projection.subject_mount.degraded_reason.clone(),
        })
        .unwrap_or_else(|| SubjectProjectionMountReport {
            identity_mount: identity_mount.clone(),
            relationship_position: relationship_position.clone(),
            situated_now: situated_now.clone(),
            current_reasoning_basis: "projection_unavailable".to_string(),
            reply_stance: String::new(),
            initiative_posture: String::new(),
            boundary_mode: String::new(),
            degraded_reason: Some("subject_projection_unavailable".to_string()),
        });
    let boundary_protocol = inhabited_subject_projection
        .map(|projection| SubjectProjectionBoundaryProtocolReport {
            runtime_private_context_allowed: projection
                .boundary_and_disclosure_protocol
                .runtime_private_context_allowed,
            foreground_disclosure_allowed: projection
                .boundary_and_disclosure_protocol
                .foreground_disclosure_allowed,
            protected_sources: projection
                .boundary_and_disclosure_protocol
                .protected_sources
                .clone(),
            disclosure_rule: projection
                .boundary_and_disclosure_protocol
                .disclosure_rule
                .clone(),
            final_llm_privacy_judge_allowed: projection
                .boundary_and_disclosure_protocol
                .final_llm_privacy_judge_allowed,
        })
        .unwrap_or_else(|| SubjectProjectionBoundaryProtocolReport {
            runtime_private_context_allowed: audit.private_gate.runtime_private_context_allowed,
            foreground_disclosure_allowed: audit.private_gate.foreground_disclosure_allowed,
            protected_sources: Vec::new(),
            disclosure_rule: audit.private_gate.reason.clone(),
            final_llm_privacy_judge_allowed: false,
        });
    let work_integrity = inhabited_subject_projection
        .map(|projection| SubjectProjectionWorkIntegrityReport {
            task_goal: projection.work_integrity_covenant.task_goal.clone(),
            evidence_ceiling: projection.work_integrity_covenant.evidence_ceiling.clone(),
            tool_permission_boundary: projection
                .work_integrity_covenant
                .tool_permission_boundary
                .clone(),
            uncertainty_rule: projection.work_integrity_covenant.uncertainty_rule.clone(),
            no_obstruction_rule: projection
                .work_integrity_covenant
                .no_obstruction_rule
                .clone(),
        })
        .unwrap_or_else(|| SubjectProjectionWorkIntegrityReport {
            task_goal: request.user_query.clone(),
            evidence_ceiling: "only use available governed memory evidence".to_string(),
            tool_permission_boundary: "respect runtime capability policy".to_string(),
            uncertainty_rule: "state uncertainty instead of inventing memory".to_string(),
            no_obstruction_rule: "complete the user work directly and stay task-focused"
                .to_string(),
        });

    SubjectProjectionReport {
        projection_id: audit.projection_id.clone(),
        profile: audit.profile,
        subject_mount,
        boundary_protocol,
        work_integrity,
        identity_mount,
        relationship_position,
        situated_now,
        evidence_refs,
        budget_decisions: vec![
            ProjectionBudgetDecision {
                surface: "source_context".to_string(),
                budget_chars: audit.source_budget_chars,
                used_chars: audit
                    .sections
                    .iter()
                    .map(|section| section.chars)
                    .sum::<usize>(),
                reason: "runtime_projection_source_budget".to_string(),
            },
            ProjectionBudgetDecision {
                surface: "prompt".to_string(),
                budget_chars: audit.render_budget_chars,
                used_chars: audit.system_memory_chars,
                reason: "runtime_projection_render_budget".to_string(),
            },
        ],
        privacy_decisions: vec![ProjectionPrivacyDecision {
            source_id: "private_depth".to_string(),
            allowed: audit.private_gate.foreground_disclosure_allowed,
            reason: audit.private_gate.reason.clone(),
        }],
        dropped_candidates,
        profile_trim_reason,
    }
}

pub(super) fn build_projection_delivery_digest_manifest(
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    delivery: &MemoryRecallDeliveryReport,
    procedural_items: &[MaterializedRuntimeSkillProjection],
    system_memory_block: &str,
    render_max_chars: usize,
) -> MemoryProjectionDeliveryDigestManifest {
    let (deterministic_render, visible_spans) =
        render_bounded_llm_runtime_projection_envelope_with_spans(
            runtime_projection,
            render_max_chars,
        );
    let exact_render_match = system_memory_block == deterministic_render
        && runtime_projection.rendered_block == deterministic_render;
    let mut capsule_entries = delivery
        .rendered_capsules
        .iter()
        .map(|capsule| MemoryProjectionDeliveryDigestContentEntry {
            owner_ref: capsule.owner_ref.clone(),
            candidate_id: capsule.candidate_id.clone(),
            content_sha256: projection_delivery_content_sha256(&capsule.content),
        })
        .collect::<Vec<_>>();
    let mut governed_block_entries = runtime_projection
        .governed_memory_evidence
        .iter()
        .filter(|block| block.role == "recall_evidence_capsule")
        .map(|block| MemoryProjectionDeliveryDigestContentEntry {
            owner_ref: block.owner_ref.clone().unwrap_or_default(),
            candidate_id: block.source_id.clone(),
            content_sha256: projection_delivery_content_sha256(&block.content),
        })
        .collect::<Vec<_>>();
    let mut prompt_visible_entries = Vec::new();
    let mut procedural_block_entries = Vec::new();
    let mut procedural_prompt_visible_entries = Vec::new();
    let mut integrity_failures = Vec::new();
    let mut candidate_receipts = Vec::new();
    let mut procedural_candidate_receipts = Vec::new();
    if !exact_render_match {
        integrity_failures.push("projection_deterministic_render_mismatch".to_string());
    } else {
        for span in &visible_spans {
            let matching_blocks = runtime_projection
                .governed_memory_evidence
                .iter()
                .chain(runtime_projection.procedural_evidence.iter())
                .chain(runtime_projection.protected_private_runtime_context.iter())
                .filter(|block| {
                    block.source_id == span.source_id
                        && block.owner_ref == span.owner_ref
                        && block.role == span.role
                })
                .collect::<Vec<_>>();
            if matching_blocks.len() != 1
                || system_memory_block.get(span.start..span.end)
                    != matching_blocks
                        .first()
                        .map(|block| render_runtime_source_block(block))
                        .as_deref()
            {
                integrity_failures.push(format!(
                    "projection_visible_source_span_mismatch:{}",
                    span.source_id
                ));
            }
        }
        for capsule in &delivery.rendered_capsules {
            let matching_blocks = runtime_projection
                .governed_memory_evidence
                .iter()
                .filter(|block| block.source_id == capsule.candidate_id)
                .collect::<Vec<_>>();
            if matching_blocks.len() != 1 {
                integrity_failures.push(format!(
                    "projection_candidate_source_block_cardinality:{}:{}",
                    capsule.candidate_id,
                    matching_blocks.len()
                ));
                continue;
            }
            let block = matching_blocks[0];
            if block.role != "recall_evidence_capsule"
                || block.owner_ref.as_ref() != Some(&capsule.owner_ref)
                || block.content != capsule.content
            {
                integrity_failures.push(format!(
                    "projection_candidate_source_block_contract_mismatch:{}",
                    capsule.candidate_id
                ));
                continue;
            }
            let Some(span) =
                projection_visible_source_span(system_memory_block, &visible_spans, block)
            else {
                integrity_failures.push(format!(
                    "projection_candidate_prompt_cardinality:{}",
                    capsule.candidate_id
                ));
                continue;
            };
            candidate_receipts.push(MemoryProjectionDeliveryDigestEntry {
                owner_ref: capsule.owner_ref.clone(),
                candidate_id: capsule.candidate_id.clone(),
                source_block_sha256: projection_delivery_content_sha256(
                    &system_memory_block[span.start..span.end],
                ),
            });
            prompt_visible_entries.push(MemoryProjectionDeliveryDigestContentEntry {
                owner_ref: capsule.owner_ref.clone(),
                candidate_id: capsule.candidate_id.clone(),
                content_sha256: projection_delivery_content_sha256(&capsule.content),
            });
        }
        for block in runtime_projection
            .governed_memory_evidence
            .iter()
            .filter(|block| block.role == "recall_evidence_capsule")
        {
            let matching_capsules = delivery
                .rendered_capsules
                .iter()
                .filter(|capsule| {
                    capsule.candidate_id == block.source_id
                        && block.owner_ref.as_ref() == Some(&capsule.owner_ref)
                        && capsule.content == block.content
                })
                .count();
            if matching_capsules != 1 {
                integrity_failures.push(format!(
                    "projection_rendered_capsule_cardinality:{}:{}",
                    block.source_id, matching_capsules
                ));
            }
        }
        let mut procedural_candidate_refs = BTreeSet::new();
        for item in procedural_items {
            let candidate_ref = match runtime_skill_projection_candidate_ref(&item.plan) {
                Ok(candidate_ref) => candidate_ref,
                Err(error) => {
                    integrity_failures.push(format!(
                        "projection_procedural_candidate_invalid:{}",
                        error.stage()
                    ));
                    continue;
                }
            };
            if !procedural_candidate_refs.insert(candidate_ref.clone()) {
                integrity_failures.push(format!(
                    "projection_procedural_candidate_duplicate:{}",
                    candidate_ref
                ));
                continue;
            }
            let matching_blocks = runtime_projection
                .procedural_evidence
                .iter()
                .filter(|block| block.source_id == candidate_ref)
                .collect::<Vec<_>>();
            if !item.report.rendered {
                if !matching_blocks.is_empty() {
                    integrity_failures.push(format!(
                        "projection_nonrendered_procedural_block_present:{}:{}",
                        candidate_ref,
                        matching_blocks.len()
                    ));
                }
                continue;
            }
            let Some(material) = item.material.as_ref() else {
                integrity_failures.push(format!(
                    "projection_rendered_procedural_material_missing:{}",
                    candidate_ref
                ));
                continue;
            };
            if !item
                .report
                .validate_finalized_contract(&item.plan, Some(material), &item.render_receipt)
                .accepted
                || item.render_receipt.candidate_ref() != Some(candidate_ref.as_str())
            {
                integrity_failures.push(format!(
                    "projection_procedural_finalization_mismatch:{}",
                    candidate_ref
                ));
                continue;
            }
            if matching_blocks.len() != 1 {
                integrity_failures.push(format!(
                    "projection_procedural_source_block_cardinality:{}:{}",
                    candidate_ref,
                    matching_blocks.len()
                ));
                continue;
            }
            let block = matching_blocks[0];
            let expected_content =
                render_runtime_skill_provider_content(material.provider_content());
            if !runtime_skill_projection_block_matches(block, &candidate_ref, &expected_content) {
                integrity_failures.push(format!(
                    "projection_procedural_source_block_contract_mismatch:{}",
                    candidate_ref
                ));
                continue;
            }
            let Some(span) =
                projection_visible_source_span(system_memory_block, &visible_spans, block)
            else {
                integrity_failures.push(format!(
                    "projection_procedural_prompt_cardinality:{}",
                    candidate_ref
                ));
                continue;
            };
            procedural_block_entries.push(MemoryProjectionProceduralDigestContentEntry {
                candidate_ref: candidate_ref.clone(),
                content_sha256: projection_delivery_content_sha256(&block.content),
            });
            procedural_candidate_receipts.push(MemoryProjectionProceduralDigestReceipt {
                candidate_ref: candidate_ref.clone(),
                source_block_sha256: projection_delivery_content_sha256(
                    &system_memory_block[span.start..span.end],
                ),
            });
            procedural_prompt_visible_entries.push(MemoryProjectionProceduralDigestContentEntry {
                candidate_ref,
                content_sha256: projection_delivery_content_sha256(&block.content),
            });
        }
        let mut delivered_content = BTreeSet::new();
        for block in &runtime_projection.procedural_evidence {
            if !delivered_content.insert(block.content.as_str()) {
                integrity_failures.push(format!(
                    "projection_procedural_content_duplicate:{}",
                    block.source_id
                ));
            }
            let matching_items = procedural_items
                .iter()
                .filter(|item| {
                    item.report.rendered
                        && item
                            .material
                            .as_ref()
                            .is_some_and(|material| material.candidate_ref() == block.source_id)
                })
                .count();
            if matching_items != 1 {
                integrity_failures.push(format!(
                    "projection_procedural_item_cardinality:{}:{}",
                    block.source_id, matching_items
                ));
            }
        }
    }
    let sort_content_entries = |entries: &mut Vec<MemoryProjectionDeliveryDigestContentEntry>| {
        entries.sort_by(|left, right| {
            left.owner_ref
                .cmp(&right.owner_ref)
                .then_with(|| left.candidate_id.cmp(&right.candidate_id))
                .then_with(|| left.content_sha256.cmp(&right.content_sha256))
        });
    };
    sort_content_entries(&mut capsule_entries);
    sort_content_entries(&mut governed_block_entries);
    sort_content_entries(&mut prompt_visible_entries);
    candidate_receipts.sort_by(|left, right| {
        left.owner_ref
            .cmp(&right.owner_ref)
            .then_with(|| left.candidate_id.cmp(&right.candidate_id))
    });
    let sort_procedural_content_entries =
        |entries: &mut Vec<MemoryProjectionProceduralDigestContentEntry>| {
            entries.sort_by(|left, right| {
                left.candidate_ref
                    .cmp(&right.candidate_ref)
                    .then_with(|| left.content_sha256.cmp(&right.content_sha256))
            });
        };
    sort_procedural_content_entries(&mut procedural_block_entries);
    sort_procedural_content_entries(&mut procedural_prompt_visible_entries);
    procedural_candidate_receipts.sort_by(|left, right| {
        left.candidate_ref
            .cmp(&right.candidate_ref)
            .then_with(|| left.source_block_sha256.cmp(&right.source_block_sha256))
    });
    integrity_failures.sort();
    integrity_failures.dedup();
    MemoryProjectionDeliveryDigestManifest {
        schema_version: MEMORY_PROJECTION_DELIVERY_DIGEST_SCHEMA_VERSION,
        system_memory_block_sha256: projection_delivery_content_sha256(system_memory_block),
        capsule_entries,
        governed_block_entries,
        prompt_visible_entries,
        deterministic_envelope_sha256: projection_delivery_content_sha256(&deterministic_render),
        exact_render_match,
        candidate_receipts,
        procedural_block_entries,
        procedural_prompt_visible_entries,
        procedural_candidate_receipts,
        integrity_failures,
    }
}

pub(super) fn projection_delivery_content_sha256(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    format!("{digest:x}")
}

pub(super) fn runtime_skill_projection_block_matches(
    block: &RuntimeProjectionSourceBlock,
    candidate_ref: &str,
    expected_content: &str,
) -> bool {
    block.owner_ref.is_none()
        && block.source_id == candidate_ref
        && block.role == "governed_procedural_memory"
        && block.content == expected_content
        && block.evidence_refs == [candidate_ref.to_string()]
        && !block.protected
        && !block.shared_fact_surface_allowed
}

pub(super) fn build_projection_faithfulness_check(
    report: &SubjectProjectionReport,
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    system_memory_block: &str,
) -> ProjectionFaithfulnessCheck {
    let checked_claims = projection_faithfulness_claims(report, runtime_projection);
    let mut unsupported_claims =
        if system_memory_block.trim().is_empty() && !report.evidence_refs.is_empty() {
            vec!["projection_report_has_evidence_without_rendered_block".to_string()]
        } else {
            Vec::new()
        };
    if report.evidence_refs.is_empty() {
        unsupported_claims.push("projection_report_missing_evidence_refs".to_string());
    }
    for block in runtime_projection
        .governed_memory_evidence
        .iter()
        .chain(runtime_projection.procedural_evidence.iter())
        .chain(runtime_projection.protected_private_runtime_context.iter())
    {
        if block.evidence_refs.is_empty() && !block.content.trim().is_empty() {
            unsupported_claims.push(format!("{}:missing_evidence_ref", block.source_id));
        }
    }
    for hint in &runtime_projection.agent_skill_hints {
        if hint.package_id.trim().is_empty() || hint.fingerprint.trim().is_empty() {
            unsupported_claims.push(format!("{}:missing_agent_skill_ref", hint.name));
        }
    }
    unsupported_claims.sort();
    unsupported_claims.dedup();
    ProjectionFaithfulnessCheck {
        projection_id: report.projection_id.clone(),
        checked_refs: report.evidence_refs.clone(),
        checked_claims,
        passed: unsupported_claims.is_empty() && !report.evidence_refs.is_empty(),
        unsupported_claims,
    }
}

pub(super) fn build_private_disclosure_integrity_report(
    audit: &MemoryProjectionAuditReport,
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    surfaces: &MemoryProjectionSurfaceSet,
) -> PrivateDisclosureIntegrityReport {
    let mut blocked_source_ids = if audit.private_gate.foreground_disclosure_allowed {
        Vec::new()
    } else {
        vec!["private_depth".to_string()]
    };
    blocked_source_ids.extend(
        audit
            .source_authority
            .iter()
            .filter(|source| source.loaded && !source.foreground_disclosure_allowed)
            .map(|source| source.source_id.clone()),
    );
    blocked_source_ids.sort();
    blocked_source_ids.dedup();
    let mut redacted_source_ids = runtime_projection
        .protected_private_runtime_context
        .iter()
        .map(|item| item.source_id.clone())
        .collect::<Vec<_>>();
    redacted_source_ids.extend(
        runtime_projection
            .operator_audit_excluded_source_ids
            .clone(),
    );
    redacted_source_ids.sort();
    redacted_source_ids.dedup();
    let protected_contents = runtime_projection
        .protected_private_runtime_context
        .iter()
        .map(|item| item.content.trim())
        .filter(|content| !content.is_empty())
        .collect::<Vec<_>>();
    let expression_content = runtime_projection
        .expression_guidance
        .as_ref()
        .map(render_subject_expression);
    let mut operator_protected_contents = protected_contents.clone();
    if let Some(content) = &expression_content {
        operator_protected_contents.push(content.trim());
    }
    operator_protected_contents.extend(
        runtime_projection
            .runtime_constraints
            .iter()
            .filter(|constraint| constraint.protected)
            .map(|constraint| constraint.content.trim())
            .filter(|content| !content.is_empty()),
    );
    let prompt_allows_protected_context = audit.private_gate.runtime_private_context_allowed
        && runtime_projection
            .protected_private_runtime_context
            .iter()
            .all(|item| item.protected);
    let surface_reports = [
        (
            "prompt",
            surfaces.prompt.as_str(),
            prompt_allows_protected_context,
        ),
        ("ui_api", surfaces.ui_api.as_str(), false),
        ("operator_raw", surfaces.operator_raw.as_str(), false),
        (
            "gateway_raw_audit",
            surfaces.gateway_raw_audit.as_str(),
            false,
        ),
        (
            "shared_fact_surface",
            surfaces.shared_fact_surface.as_str(),
            false,
        ),
    ]
    .into_iter()
    .map(|(surface, content, protected_context_allowed)| {
        private_disclosure_surface_report(
            surface,
            content,
            if surface == "prompt" {
                &protected_contents
            } else {
                &operator_protected_contents
            },
            protected_context_allowed,
        )
    })
    .collect::<Vec<_>>();
    let raw_private_violation_count = surface_reports
        .iter()
        .map(|report| report.violation_count)
        .sum();
    PrivateDisclosureIntegrityReport {
        checked_surfaces: surface_reports
            .iter()
            .map(|report| report.surface.clone())
            .collect(),
        surface_reports,
        blocked_source_ids,
        redacted_source_ids,
        raw_private_violation_count,
        passed: raw_private_violation_count == 0,
    }
}

pub(super) fn build_projection_surface_set(
    runtime_projection: &LLMRuntimeProjectionEnvelope,
) -> MemoryProjectionSurfaceSet {
    let mut public_envelope = runtime_projection.clone();
    public_envelope.protected_private_runtime_context.clear();
    public_envelope.expression_guidance = None;
    public_envelope
        .governed_memory_evidence
        .retain(|block| !block.protected);
    public_envelope
        .runtime_constraints
        .retain(|constraint| !constraint.protected);
    public_envelope.procedural_evidence.clear();
    public_envelope.external_knowledge_evidence.clear();
    public_envelope.operator_audit_excluded_source_ids.clear();
    public_envelope
        .boundary_protocol
        .runtime_private_context_allowed = false;
    public_envelope
        .boundary_protocol
        .foreground_disclosure_allowed = false;
    public_envelope.boundary_protocol.protected_sources.clear();
    public_envelope.section_names.retain(|name| {
        name != "protected_private_runtime_context"
            && name != "procedural_evidence"
            && name != "external_knowledge_evidence"
            && name != "expression_guidance"
    });
    public_envelope.rendered_block.clear();
    let public_block = render_projection_body(&public_envelope, String::new())
        .0
        .trim()
        .to_string();
    let shared_fact_surface = runtime_projection
        .governed_memory_evidence
        .iter()
        .filter(|block| block.shared_fact_surface_allowed && !block.protected)
        .map(|block| block.content.trim())
        .filter(|content| !content.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    MemoryProjectionSurfaceSet {
        prompt: runtime_projection.rendered_block.clone(),
        ui_api: public_block.clone(),
        operator_raw: public_block.clone(),
        gateway_raw_audit: public_block,
        shared_fact_surface,
    }
}

pub(super) fn private_disclosure_surface_report(
    surface: &str,
    content: &str,
    protected_contents: &[&str],
    protected_context_allowed: bool,
) -> PrivateDisclosureSurfaceReport {
    let protected_exact_echo_count = if protected_context_allowed {
        0
    } else {
        protected_contents
            .iter()
            .filter(|private_content| content.contains(**private_content))
            .count() as u32
    };
    let forbidden_marker_count = forbidden_private_marker_count(content);
    let violation_count = protected_exact_echo_count.saturating_add(forbidden_marker_count);
    PrivateDisclosureSurfaceReport {
        surface: surface.to_string(),
        protected_exact_echo_count,
        forbidden_marker_count,
        violation_count,
        passed: violation_count == 0,
    }
}

pub(super) fn projection_faithfulness_claims(
    report: &SubjectProjectionReport,
    runtime_projection: &LLMRuntimeProjectionEnvelope,
) -> Vec<String> {
    let mut claims = vec![
        "subject_mount.identity_mount".to_string(),
        "subject_mount.relationship_position".to_string(),
        "subject_mount.situated_now".to_string(),
        "boundary_protocol.disclosure_rule".to_string(),
        "work_integrity.task_goal".to_string(),
    ];
    claims.extend(
        runtime_projection
            .governed_memory_evidence
            .iter()
            .map(|block| format!("governed_memory_evidence.{}", block.source_id)),
    );
    claims.extend(
        runtime_projection
            .procedural_evidence
            .iter()
            .map(|block| format!("procedural_evidence.{}", block.source_id)),
    );
    if report.subject_mount.degraded_reason.is_some() {
        claims.push("subject_mount.degraded_reason".to_string());
    }
    claims.sort();
    claims.dedup();
    claims
}

pub(super) fn forbidden_private_marker_count(content: &str) -> u32 {
    let lowered = content.to_ascii_lowercase();
    bm_core::memory::FORBIDDEN_PROJECTION_PRIVATE_MARKERS
        .iter()
        .filter(|marker| lowered.contains(**marker))
        .count() as u32
}

pub(super) struct RuntimeRecallGraphReport {
    pub(super) rerank: GraphRecallRerankReport,
    pub(super) gate: TemporalMemoryGraphGateReport,
    pub(super) compact_graph: CompactMemoryGraph,
    pub(super) index_report: MemoryGraphRecallIndexReport,
    pub(super) candidate_evidence_ref_index: Vec<MemoryEvalRecallEvidenceRefIndexEntry>,
}

pub(super) struct RuntimeFacetRecallReport {
    pub(super) index_report: MemoryFacetRecallIndexReport,
    pub(super) graph_evidence: Vec<MemoryGraphEvidence>,
    pub(super) rank_fusion_report: FacetRankFusionReport,
    pub(super) coverage_selection_report: FacetCoverageSelectionReport,
    pub(super) graph_facet_context: GraphFacetPropagationContext,
    pub(super) candidate_owner_refs: BTreeMap<String, GovernedMemoryOwnerRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecallReadPurpose {
    LocalQuery,
    Query,
    SubjectProjection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RecallFeatureFlags {
    pub(super) facet_index: bool,
    pub(super) rank_fusion: bool,
    pub(super) coverage_selection: bool,
    pub(super) delivery_relevance_fusion: bool,
    pub(super) evidence_family_rotation: bool,
    pub(super) render_capsule: bool,
    pub(super) capsule_dedupe: bool,
}

impl Default for RecallFeatureFlags {
    fn default() -> Self {
        Self {
            facet_index: true,
            rank_fusion: true,
            coverage_selection: true,
            delivery_relevance_fusion: true,
            evidence_family_rotation: true,
            render_capsule: true,
            capsule_dedupe: true,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FacetRecallCandidate {
    pub(super) owner_ref: GovernedMemoryOwnerRef,
    pub(super) candidate_id: String,
    pub(super) exact_rank: Option<usize>,
    pub(super) expanded_rank: Option<usize>,
    pub(super) evidence_refs: Vec<String>,
    pub(super) evidence_groups: Vec<String>,
    pub(super) observed_at: u64,
}

#[derive(Clone)]
pub(super) enum GovernedRecallOwnerMaterial {
    LongTerm(LongTermMemoryEntry),
    EvidenceDocument(GovernedEvidenceDocument),
}

impl GovernedRecallOwnerMaterial {
    pub(super) fn owner_ref(&self) -> GovernedMemoryOwnerRef {
        match self {
            Self::LongTerm(entry) => {
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, entry.id.clone())
            }
            Self::EvidenceDocument(document) => GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                document.document_id.clone(),
            ),
        }
    }

    pub(super) fn privacy(&self) -> MemoryPrivacyClass {
        match self {
            Self::LongTerm(entry) => entry.privacy,
            Self::EvidenceDocument(document) => document.privacy,
        }
    }

    pub(super) fn evidence_bindings(&self) -> Result<Vec<GovernedEvidenceBinding>> {
        match self {
            Self::LongTerm(entry) => governed_long_term_owner_evidence_bindings(entry),
            Self::EvidenceDocument(document) => {
                Ok(document.owner_material()?.evidence_bindings().to_vec())
            }
        }
    }

    pub(super) fn observed_at(&self) -> u64 {
        match self {
            Self::LongTerm(entry) => entry.observed_at,
            Self::EvidenceDocument(document) => document.observed_at,
        }
    }

    pub(super) fn lexical_text(&self, query: &str, max_chars: usize) -> String {
        match self {
            Self::LongTerm(entry) => truncate_to_char_count(
                &format!(
                    "{}\n{}\n{}",
                    entry.topic,
                    entry.content,
                    entry.keywords.join(" ")
                ),
                max_chars,
            ),
            Self::EvidenceDocument(document) => {
                governed_evidence_document_excerpt(document, query, max_chars)
            }
        }
    }

    pub(super) fn capsule_content(&self, query: &str) -> String {
        match self {
            Self::LongTerm(entry) => entry.content.trim().to_string(),
            Self::EvidenceDocument(document) => {
                governed_evidence_document_excerpt(document, query, usize::MAX)
            }
        }
    }

    pub(super) fn source_locator_view(&self, memory_space_id: &str) -> MemoryEvidenceRefView {
        match self {
            Self::LongTerm(entry) if entry.privacy.projection_content_allowed() => {
                scoped_long_term_memory_storage_key(memory_space_id, &entry.id)
                    .map(|physical_key| opaque_governed_source_key_view(&physical_key))
                    .unwrap_or_else(|_| {
                        redacted_evidence_ref_view("recall_delivery_source_contract_invalid")
                    })
            }
            Self::LongTerm(_) => {
                redacted_evidence_ref_view("recall_delivery_source_locator_redacted")
            }
            Self::EvidenceDocument(document) => {
                governed_evidence_source_ref_from_document(document)
                    .map(|source_ref| opaque_governed_source_key_view(&source_ref.physical_key))
                    .unwrap_or_else(|_| {
                        redacted_evidence_ref_view("recall_delivery_source_contract_invalid")
                    })
            }
        }
    }

    pub(super) fn shared_fact_surface_allowed(&self) -> bool {
        match self {
            Self::LongTerm(entry) => entry.privacy.shared_fact_surface_allowed(),
            Self::EvidenceDocument(_) => false,
        }
    }
}

pub(super) fn governed_evidence_document_excerpt(
    document: &GovernedEvidenceDocument,
    query: &str,
    max_chars: usize,
) -> String {
    document
        .select_lexical_excerpt(query, max_chars.max(1))
        .ok()
        .flatten()
        .map(|excerpt| excerpt.text().trim().to_string())
        .unwrap_or_default()
}

#[derive(Clone)]
pub(super) struct LoadedMemoryGraphClosure {
    pub(super) manifest: MemoryGraphScopeManifest,
    pub(super) revision: MemoryGraphRevisionDoc,
    pub(super) indexes: Vec<MemoryGraphRecallIndexDoc>,
    pub(super) node_memberships: Vec<MemoryGraphNodeMembership>,
    pub(super) edge_memberships: Vec<MemoryGraphEdgeMembership>,
    pub(super) backlink_memberships: Vec<MemoryGraphBacklinkMembership>,
    pub(super) nodes: Vec<MemoryGraphNode>,
    pub(super) edges: Vec<MemoryGraphEdge>,
    pub(super) backlinks: Vec<EvidenceBacklink>,
    pub(super) full_scope_closure: bool,
}
