#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

pub(super) fn runtime_awareness_profile_label(profile: ProfileId) -> &'static str {
    match profile {
        ProfileId::EspStandaloneMemory => "embedded standalone memory",
        ProfileId::EspEmbeddedSdk => "embedded SDK memory",
        ProfileId::LinuxDeviceStandaloneMemory => "Linux device standalone memory",
        ProfileId::LinuxDeviceEmbeddedSdk => "Linux device SDK memory",
        ProfileId::DesktopMacosStandaloneMemory => "macOS desktop standalone memory",
        ProfileId::DesktopMacosEmbeddedSdk => "macOS desktop SDK memory",
        ProfileId::DesktopMacosDevFull => "macOS development runtime",
        ProfileId::DesktopLinuxEmbeddedSdk => "Linux desktop SDK memory",
        ProfileId::DesktopWindowsEmbeddedSdk => "Windows desktop SDK memory",
        ProfileId::DesktopWindowsDevFull => "Windows development runtime",
        ProfileId::ServerLinuxMemoryGateway => "server memory gateway",
        ProfileId::ServerLinuxDevFull => "server development runtime",
    }
}

pub(super) fn prompt_context_hit_count(context: &crate::PromptMemoryContext) -> usize {
    context
        .shared_factual_recall_report
        .selected_count
        .saturating_add(context.continuity_capsule_report.selected_count)
        .saturating_add(context.archive_recall_report.selected_count)
        .saturating_add(context.runtime_skill_recall_report.selected_count)
        .saturating_add(
            context
                .task_recall_report
                .as_ref()
                .map(|report| report.selected_count)
                .unwrap_or(0),
        )
        .saturating_add(usize::from(context.long_term_memory_text.is_some()))
        .saturating_add(usize::from(context.continuity_capsule_text.is_some()))
        .saturating_add(usize::from(context.archive_evidence_text.is_some()))
        .saturating_add(usize::from(context.runtime_skill_text.is_some()))
        .saturating_add(usize::from(context.task_recall_text.is_some()))
}

pub(super) fn working_recall_hit_count(working: &crate::WorkingRecallInspection) -> usize {
    working
        .shared_factual_report
        .selected_count
        .saturating_add(working.continuity_capsule_report.selected_count)
        .saturating_add(working.archive_recall_report.selected_count)
        .saturating_add(working.runtime_skill_report.selected_count)
        .saturating_add(
            working
                .task_recall_report
                .as_ref()
                .map(|report| report.selected_count)
                .unwrap_or(0),
        )
        .saturating_add(usize::from(working.long_term_memory_text.is_some()))
        .saturating_add(usize::from(working.continuity_capsule_text.is_some()))
        .saturating_add(usize::from(working.archive_evidence_text.is_some()))
        .saturating_add(usize::from(working.runtime_skill_text.is_some()))
        .saturating_add(usize::from(working.task_recall_text.is_some()))
}

pub(super) fn projection_source_runtime_text<'a>(
    context: &'a crate::PromptMemoryContext,
    source_id: &str,
) -> Option<&'a str> {
    match source_id {
        "summary" => context.summary_text.as_deref(),
        "message_summary" => context.message_summary_text.as_deref(),
        "long_term_memory" => context.long_term_memory_text.as_deref(),
        "continuity_capsule" => context.continuity_capsule_text.as_deref(),
        "archive_evidence" => context.archive_evidence_text.as_deref(),
        "runtime_skill" => context.runtime_skill_text.as_deref(),
        "recent_turn_observation" => context.recent_turn_observation_text.as_deref(),
        "work_continuity" => context.work_continuity_text.as_deref(),
        "execution_state" => context.execution_state_text.as_deref(),
        "task_workspace" => context.task_workspace_text.as_deref(),
        "task_recall" => context.task_recall_text.as_deref(),
        "world_snapshot" => context.world_snapshot_text.as_deref(),
        "world_sense" => context.world_sense_text.as_deref(),
        "self_state" => context.self_state_text.as_deref(),
        "self_model" => context.self_model_text.as_deref(),
        "inner_life" => context.inner_life_text.as_deref(),
        "self_continuity" => context.self_continuity_text.as_deref(),
        "subject_working_continuity" => context.subject_working_continuity_text.as_deref(),
        "private_workspace" => context.private_workspace_text.as_deref(),
        "private_garden" => context.private_garden_text.as_deref(),
        "mental_privacy" => context.mental_privacy_text.as_deref(),
        "mental_privacy_adjudication" => context.mental_privacy_adjudication_text.as_deref(),
        _ => None,
    }
}

pub(super) fn compact_runtime_projection_content(value: &str, max_len: usize) -> String {
    let compact = value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    truncate_to_char_count(compact.trim(), max_len)
}

pub(super) fn truncate_to_char_count(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    value.chars().take(max_chars).collect()
}

pub(super) fn truncate_to_byte_boundary(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

pub(super) fn validate_turn_scope(
    scope: &MemoryScope,
    scoped_runtime: &SubjectScopedRuntime,
    turn: &CanonicalTurnDelta,
) -> Result<()> {
    let subject_id = scoped_runtime.mounted_subject_id.as_str();
    if turn.turn_id.trim().is_empty() {
        return Err(Error::config(
            "canonical_turn_delta",
            "turn_id must not be empty",
        ));
    }
    if turn.conversation.channel.trim() != scope.channel {
        return Err(Error::config(
            "canonical_turn_delta",
            "turn conversation channel must match runtime scope",
        ));
    }
    if turn.conversation.chat_id.trim() != scope.chat_id {
        return Err(Error::config(
            "canonical_turn_delta",
            "turn conversation chat_id must match runtime scope",
        ));
    }
    if let Some(scope_conversation_id) = scope.conversation_id.as_deref() {
        let turn_conversation_id = turn
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(turn.conversation.chat_id.as_str())
            .trim();
        if turn_conversation_id != scope_conversation_id {
            return Err(Error::config(
                "canonical_turn_delta",
                "turn conversation_id must match runtime scope",
            ));
        }
    }
    if turn.subject.trim().is_empty() {
        return Err(Error::config(
            "canonical_turn_delta",
            "turn subject must not be empty",
        ));
    }
    if turn.subject.trim() != subject_id {
        return Err(Error::config(
            "canonical_turn_delta",
            "turn subject must match runtime subject",
        ));
    }
    if let Some(actor) = &turn.actor {
        if actor
            .subject_id
            .as_deref()
            .is_some_and(|value| value != subject_id)
            || actor
                .mounted_subject_id
                .as_deref()
                .is_some_and(|value| value != subject_id)
            || actor
                .actor_subject_id
                .as_deref()
                .is_some_and(|value| value != scoped_runtime.actor_subject_id)
        {
            return Err(Error::invalid_input(
                "canonical_turn_actor",
                "explicit attribution must match the mounted subject and scoped actor",
            ));
        }
    }
    Ok(())
}

pub(super) fn latest_user_content(turn: &CanonicalTurnDelta) -> String {
    turn.input_messages
        .iter()
        .rev()
        .find(|message| {
            message.role.eq_ignore_ascii_case("user") && !message.content.trim().is_empty()
        })
        .map(|message| message.content.trim().to_string())
        .unwrap_or_default()
}

pub(super) fn assistant_content(turn: &CanonicalTurnDelta) -> Option<String> {
    if turn.delivery_status != MemoryTurnDeliveryStatus::Delivered {
        return None;
    }
    // This is a derived text view for existing maintenance inputs. Message
    // identity and settlement remain authoritative only in the Transcript.
    let content = turn
        .assistant_messages
        .iter()
        .filter(|entry| entry.settlement == bm_core::memory::AssistantMessageSettlement::Complete)
        .map(|entry| entry.message.content.trim())
        .filter(|content| !content.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!content.is_empty()).then_some(content)
}

#[cfg(test)]
mod assistant_content_contract_tests {
    use super::super::*;

    fn turn(status: MemoryTurnDeliveryStatus) -> CanonicalTurnDelta {
        CanonicalTurnDelta {
            turn_id: "assistant-content-contract".into(),
            conversation: bm_core::memory::ConversationScope {
                channel: "test".into(),
                chat_id: "chat".into(),
                conversation_id: None,
            },
            subject: "agent".into(),
            delivery_status: status,
            source: bm_core::memory::MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "test".into(),
                provider: None,
                protocol: bm_core::memory::MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("请继续")],
            assistant_messages: vec![
                bm_core::memory::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("先说第一段。"),
                ),
                bm_core::memory::TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant("再说第二段。"),
                ),
            ],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        }
    }

    #[test]
    fn complete_turn_maintenance_view_keeps_all_messages_in_order() {
        assert_eq!(
            assistant_content(&turn(MemoryTurnDeliveryStatus::Delivered)).as_deref(),
            Some("先说第一段。\n\n再说第二段。"),
        );
    }

    #[test]
    fn cancelled_turn_messages_are_not_a_completed_reply_for_learning() {
        let mut cancelled = turn(MemoryTurnDeliveryStatus::Cancelled);
        cancelled.assistant_messages.push(
            bm_core::memory::TranscriptAssistantMessage::interrupted_delivered_prefix(
                TranscriptInputMessage::assistant("第三段的前缀"),
            ),
        );
        assert_eq!(assistant_content(&cancelled), None);
    }
}

pub(super) fn semantic_report_from_maintenance(
    maintenance: &MemoryMaintenanceReport,
    long_term_refresh: Option<&LongTermMemoryRefreshOutcome>,
) -> PostTurnSemanticGovernanceReport {
    let Some(report) = maintenance.report.as_ref() else {
        return PostTurnSemanticGovernanceReport::skipped("maintenance_report_unavailable");
    };
    let extraction_requested = matches!(
        report.extraction_request_outcome,
        LongTermMemoryRefreshRequestOutcome::Requested
    );
    let extraction_failed = matches!(
        report.extraction_request_outcome,
        LongTermMemoryRefreshRequestOutcome::RequestFailed
    );
    let factual_signal = report.factual_refresh_suggested
        || extraction_requested
        || extraction_failed
        || report.factual_coordination_summary.is_some();
    let mut plane_reports = Vec::new();
    if factual_signal || long_term_refresh.is_some() {
        let (decision, authority, accepted_count, reason) = match long_term_refresh {
            Some(LongTermMemoryRefreshOutcome::Processed { changed_count, .. })
                if *changed_count > 0 =>
            {
                (
                    GovernedWriteDecision::Accepted,
                    MemoryWriteAuthority::LlmGovernedSemantic,
                    *changed_count,
                    "long_term_extraction_applied".to_string(),
                )
            }
            Some(LongTermMemoryRefreshOutcome::Processed { .. }) => (
                GovernedWriteDecision::NotApplicable,
                MemoryWriteAuthority::LlmGovernedSemantic,
                0,
                "long_term_extraction_noop".to_string(),
            ),
            Some(LongTermMemoryRefreshOutcome::Deferred { .. }) => (
                GovernedWriteDecision::Deferred,
                MemoryWriteAuthority::RuntimeDeterministic,
                0,
                "long_term_extraction_deferred".to_string(),
            ),
            Some(LongTermMemoryRefreshOutcome::Failed { .. }) => (
                GovernedWriteDecision::Rejected,
                MemoryWriteAuthority::LlmGovernedSemantic,
                0,
                "long_term_extraction_failed".to_string(),
            ),
            None if extraction_requested || report.factual_refresh_suggested => (
                GovernedWriteDecision::Deferred,
                MemoryWriteAuthority::RuntimeDeterministic,
                0,
                if extraction_requested {
                    "long_term_extraction_requested".to_string()
                } else {
                    "factual_refresh_suggested".to_string()
                },
            ),
            None if extraction_failed => (
                GovernedWriteDecision::Rejected,
                MemoryWriteAuthority::RuntimeDeterministic,
                0,
                "long_term_extraction_request_failed".to_string(),
            ),
            None => (
                GovernedWriteDecision::NotApplicable,
                MemoryWriteAuthority::RuntimeDeterministic,
                0,
                "factual_plane_checked".to_string(),
            ),
        };
        plane_reports.push(MemoryPlaneGovernanceReport {
            domain: MemoryWriteDomain::Program,
            plane: "long_term_memory".to_string(),
            authority,
            decision,
            reason,
            evidence_refs: Vec::new(),
            privacy_decision: "runtime_policy".to_string(),
            profile_decision: "profile_capability_checked".to_string(),
        });
        let proposal_count = if accepted_count > 0 {
            accepted_count
        } else if plane_reports
            .last()
            .is_some_and(|plane| plane.decision != GovernedWriteDecision::NotApplicable)
        {
            1
        } else {
            0
        };
        let rejected_count = usize::from(
            plane_reports
                .last()
                .is_some_and(|plane| plane.decision == GovernedWriteDecision::Rejected),
        );
        let deferred_count = usize::from(
            plane_reports
                .last()
                .is_some_and(|plane| plane.decision == GovernedWriteDecision::Deferred),
        );
        return PostTurnSemanticGovernanceReport {
            attempted: true,
            executed: true,
            skipped_reason: None,
            proposal_count,
            accepted_count,
            accepted_candidate_ids: Vec::new(),
            rejected_count,
            deferred_count,
            plane_reports,
            soul_candidate_handoffs: Vec::new(),
        };
    }

    PostTurnSemanticGovernanceReport {
        attempted: true,
        executed: true,
        skipped_reason: None,
        proposal_count: 0,
        accepted_count: 0,
        accepted_candidate_ids: Vec::new(),
        rejected_count: 0,
        deferred_count: 0,
        plane_reports,
        soul_candidate_handoffs: Vec::new(),
    }
}

pub(super) const REL_PATH_DEFERRED_GOVERNANCE_JOBS: &str = "memory/governance_jobs/pending.json";

pub(super) fn reject_legacy_governance_queue(platform: &dyn Platform) -> Result<()> {
    if platform
        .state_fs()
        .read(REL_PATH_DEFERRED_GOVERNANCE_JOBS)?
        .is_some_and(|bytes| !bytes.is_empty())
    {
        return Err(Error::config(
            "post_turn_governance_legacy_queue",
            "legacy_governance_queue_reset_required",
        ));
    }
    Ok(())
}

pub(super) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub(super) fn sha256_field_digest(fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for field in fields {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field);
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(super) fn memory_operation_visibility_bits(visibility: MemoryOperationVisibility) -> [u8; 6] {
    [
        u8::from(visibility.profile_allowed),
        u8::from(visibility.compiled),
        u8::from(visibility.config_enabled),
        u8::from(visibility.permission_allowed),
        u8::from(visibility.privacy_allowed),
        u8::from(visibility.visible),
    ]
}

pub(super) fn long_term_control_operation(
    mutation: &MemoryLongTermMutation,
) -> bm_core::memory::LongTermControlOperation {
    match mutation {
        MemoryLongTermMutation::Correct { .. } => LongTermControlOperation::Correct,
        MemoryLongTermMutation::Supersede { .. } => LongTermControlOperation::Supersede,
        MemoryLongTermMutation::Invalidate { .. } => LongTermControlOperation::Invalidate,
        MemoryLongTermMutation::Delete { .. } => LongTermControlOperation::Delete,
        MemoryLongTermMutation::ForgetByQuery { .. } => LongTermControlOperation::ForgetByQuery,
        MemoryLongTermMutation::MarkStale { .. } => LongTermControlOperation::MarkStale,
        MemoryLongTermMutation::ChangeScope { .. } => LongTermControlOperation::ChangeScope,
        MemoryLongTermMutation::ChangePrivacy { .. } => LongTermControlOperation::ChangePrivacy,
    }
}

pub(super) fn bound_text_for_budget(value: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut out = value.chars().take(max_chars).collect::<String>();
    if out.len() > max_bytes {
        out = truncate_to_byte_boundary(&out, max_bytes);
    }
    out
}

pub(super) fn max_pressure(left: PressureLevel, right: PressureLevel) -> PressureLevel {
    match (left, right) {
        (PressureLevel::Critical, _) | (_, PressureLevel::Critical) => PressureLevel::Critical,
        (PressureLevel::Cautious, _) | (_, PressureLevel::Cautious) => PressureLevel::Cautious,
        _ => PressureLevel::Normal,
    }
}

pub(super) fn current_resource_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) fn checked_non_empty<'a>(
    value: &'a str,
    stage: &'static str,
    message: &str,
) -> Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Error::config(stage, message));
    }
    Ok(trimmed)
}

pub(super) fn transcript_replay_limit(
    runtime_budget: &RuntimeBudgetReport,
    requested_limit: usize,
) -> usize {
    requested_limit.max(1).min(
        runtime_budget
            .transcript_governance_budget
            .transcript_page_size
            .max(1),
    )
}

pub(super) fn validate_timeline_anchor_subject(
    anchor: &TranscriptTimelineAnchor,
    mounted_subject_id: &str,
) -> Result<()> {
    let anchor = match anchor {
        TranscriptTimelineAnchor::Before(anchor)
        | TranscriptTimelineAnchor::After(anchor)
        | TranscriptTimelineAnchor::Around(anchor) => Some(anchor),
        TranscriptTimelineAnchor::Latest
        | TranscriptTimelineAnchor::AroundSequence(_)
        | TranscriptTimelineAnchor::FirstVisibleInRange(_) => None,
    };
    if anchor.is_some_and(|anchor| anchor.locator.mounted_subject_id != mounted_subject_id) {
        return Err(Error::config(
            "query.transcript.timeline",
            "timeline_anchor_subject_scope_mismatch",
        ));
    }
    Ok(())
}

pub(super) fn validate_transcript_candidate_head(
    head: &bm_core::memory::ConversationCatalogHead,
    memory_space_id: &str,
    mounted_subject_id: &str,
    expected_key: Option<&ConversationKey>,
    stage: &'static str,
) -> Result<()> {
    head.validate()?;
    if head.key.memory_space_id != memory_space_id
        || head.mounted_subject_id != mounted_subject_id
        || expected_key.is_some_and(|key| head.key != *key)
    {
        return Err(Error::config(
            stage,
            "transcript_candidate_head_scope_mismatch",
        ));
    }
    Ok(())
}

pub(super) fn validate_transcript_candidate_records(
    records: &[TranscriptTurnRecord],
    key: &ConversationKey,
    mounted_subject_id: &str,
    stage: &'static str,
) -> Result<()> {
    if records
        .iter()
        .any(|record| record.key != *key || record.subject != mounted_subject_id)
    {
        return Err(Error::config(
            stage,
            "transcript_candidate_record_scope_mismatch",
        ));
    }
    Ok(())
}

pub(super) fn redacted_transcript_candidate_slice(
    transcript_store: &dyn ConversationTranscriptStore,
    key: &ConversationKey,
    mounted_subject_id: &str,
    records: &[TranscriptTurnRecord],
    view: TranscriptReplayView,
) -> Result<RedactedTranscriptSlice> {
    validate_transcript_candidate_records(
        records,
        key,
        mounted_subject_id,
        "query.transcript.redaction",
    )?;
    let mut attrs = Vec::new();
    for record in records {
        attrs.extend(transcript_store.list_transcript_attrs(
            key,
            mounted_subject_id,
            Some(&record.turn_id),
        )?);
    }
    Ok(RedactedTranscriptSlice::from_records_with_attrs(
        key.clone(),
        view,
        records,
        &attrs,
    ))
}

pub(super) fn transcript_message_by_id<'a>(
    record: &'a TranscriptTurnRecord,
    message_id: &str,
) -> Option<&'a bm_core::memory::TranscriptMessageRecord> {
    record
        .input_messages
        .iter()
        .chain(record.assistant_messages.iter().map(|entry| &entry.message))
        .find(|message| message.message_id == message_id)
}

pub(super) fn redacted_transcript_message_by_id<'a>(
    slice: &'a RedactedTranscriptSlice,
    message_id: &str,
) -> Option<&'a bm_core::memory::RedactedTranscriptMessage> {
    slice.turns.iter().find_map(|turn| {
        turn.input_messages
            .iter()
            .chain(turn.assistant_messages.iter().map(|entry| &entry.message))
            .find(|message| message.message_id == message_id)
    })
}

pub(super) fn transcript_record_matches_search_lifecycle(
    record: &TranscriptTurnRecord,
    lifecycle: bm_core::memory::TranscriptSearchLifecycle,
) -> bool {
    match lifecycle {
        bm_core::memory::TranscriptSearchLifecycle::ActiveOnly => {
            record.lifecycle_state == TranscriptLifecycleState::Active
        }
        bm_core::memory::TranscriptSearchLifecycle::ActiveAndArchived => matches!(
            record.lifecycle_state,
            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
        ),
    }
}

pub(super) fn transcript_message_is_visible(
    transcript_store: &dyn ConversationTranscriptStore,
    record: &TranscriptTurnRecord,
    message_id: &str,
    view: TranscriptReplayView,
) -> Result<bool> {
    let slice = redacted_transcript_candidate_slice(
        transcript_store,
        &record.key,
        &record.subject,
        std::slice::from_ref(record),
        view,
    )?;
    Ok(slice.turns.first().is_some_and(|turn| {
        turn.input_messages
            .iter()
            .chain(turn.assistant_messages.iter().map(|entry| &entry.message))
            .any(|message| {
                message.message_id == message_id && !message.redacted && message.content.is_some()
            })
    }))
}

pub(super) fn validate_transcript_attr_write_request(
    transcript_store: &dyn ConversationTranscriptStore,
    key: &ConversationKey,
    mounted_subject_id: &str,
    attrs: &[TranscriptAttrEnvelope],
) -> Result<TranscriptAttrWriteReport> {
    let mut accepted_attrs = Vec::new();
    let mut rejected_attrs = Vec::new();
    for attr in attrs {
        if attr.target.key != *key {
            rejected_attrs.push(transcript_attr_rejection(
                attr,
                "transcript_attr_target_key_mismatch",
            ));
            continue;
        }
        let Some(turn) =
            transcript_store.get_turn(key, mounted_subject_id, &attr.target.turn_id)?
        else {
            rejected_attrs.push(transcript_attr_rejection(
                attr,
                "transcript_attr_target_turn_missing",
            ));
            continue;
        };
        match attr.validate_for_record(&turn) {
            Ok(()) => accepted_attrs.push(attr.clone()),
            Err(error) => rejected_attrs.push(transcript_attr_rejection(attr, error.to_string())),
        }
    }
    Ok(TranscriptAttrWriteReport {
        key: key.clone(),
        accepted_attrs,
        rejected_attrs,
    })
}

pub(super) fn transcript_attr_rejection(
    attr: &TranscriptAttrEnvelope,
    reason: impl Into<String>,
) -> TranscriptAttrWriteRejection {
    TranscriptAttrWriteRejection {
        attr_id: attr.attr_id.clone(),
        attr_key: attr.key.clone(),
        reason: reason.into(),
    }
}

pub(super) fn transcript_attr_write_redactions_preview(
    attrs: &[TranscriptAttrEnvelope],
    rejections: &[TranscriptAttrWriteRejection],
    redaction_items_limit: usize,
) -> (Vec<TranscriptRedactionReportItem>, bool) {
    let mut redactions = Vec::new();
    for rejection in rejections {
        let attr = attrs
            .iter()
            .find(|attr| attr.attr_id == rejection.attr_id && attr.key == rejection.attr_key);
        let reason = transcript_attr_write_redaction_reason(&rejection.reason);
        redactions.push(TranscriptRedactionReportItem {
            turn_id: attr
                .map(|attr| attr.target.turn_id.clone())
                .unwrap_or_else(|| "*".to_string()),
            message_id: attr.and_then(|attr| attr.target.message_id.clone()),
            host_ref_index: None,
            attr_id: Some(rejection.attr_id.clone()),
            attr_key: Some(rejection.attr_key.clone()),
            reason,
            source_authority: None,
            view: TranscriptReplayView::OperatorAudit,
        });
    }
    let limit = redaction_items_limit.max(1);
    let profile_budget_applied = redactions.len() > limit;
    if profile_budget_applied {
        redactions.truncate(limit);
    }
    (redactions, profile_budget_applied)
}

pub(super) fn transcript_attr_write_redaction_reason(reason: &str) -> TranscriptRedactionReason {
    if reason.contains("max_value_bytes")
        || reason.contains("value exceeds")
        || reason.contains("value_kind")
    {
        TranscriptRedactionReason::AttrValueBudget
    } else {
        TranscriptRedactionReason::AttrVisibility
    }
}

pub(super) fn apply_transcript_governance_budget_to_slice(
    slice: &mut RedactedTranscriptSlice,
    budget: TranscriptGovernanceBudget,
) {
    let host_ref_limit = budget.host_refs_per_turn.max(1);
    let turn_attr_limit = budget.max_attrs_per_turn.max(1);
    let message_attr_limit = budget.max_attrs_per_message.max(1);
    let mut profile_budget_limited = false;
    for turn in &mut slice.turns {
        let original_len = turn.host_refs.len();
        if original_len > host_ref_limit {
            for index in host_ref_limit..original_len {
                slice.redactions.push(TranscriptRedactionReportItem {
                    turn_id: turn.turn_id.clone(),
                    message_id: None,
                    host_ref_index: Some(index),
                    attr_id: None,
                    attr_key: None,
                    reason: TranscriptRedactionReason::ProfileBudget,
                    source_authority: None,
                    view: slice.view,
                });
            }
            turn.host_refs.truncate(host_ref_limit);
            slice.audit.redacted_host_refs = slice
                .audit
                .redacted_host_refs
                .saturating_add(original_len.saturating_sub(host_ref_limit));
            profile_budget_limited = true;
        }
        if truncate_transcript_attrs_for_budget(
            &turn.turn_id,
            None,
            &mut turn.attrs,
            turn_attr_limit,
            slice.view,
            &mut slice.redactions,
        ) {
            profile_budget_limited = true;
        }
        for message in &mut turn.input_messages {
            if truncate_transcript_attrs_for_budget(
                &turn.turn_id,
                Some(&message.message_id),
                &mut message.attrs,
                message_attr_limit,
                slice.view,
                &mut slice.redactions,
            ) {
                profile_budget_limited = true;
            }
        }
        for entry in &mut turn.assistant_messages {
            let message = &mut entry.message;
            if truncate_transcript_attrs_for_budget(
                &turn.turn_id,
                Some(&message.message_id),
                &mut message.attrs,
                message_attr_limit,
                slice.view,
                &mut slice.redactions,
            ) {
                profile_budget_limited = true;
            }
        }
    }

    let redaction_limit = budget.redaction_items_per_page.max(1);
    if slice.redactions.len() > redaction_limit {
        slice.redactions.truncate(redaction_limit);
        profile_budget_limited = true;
    }
    slice.audit.redaction_reasons = transcript_redaction_reasons(&slice.redactions);
    if profile_budget_limited
        && !slice
            .audit
            .redaction_reasons
            .contains(&TranscriptRedactionReason::ProfileBudget)
    {
        slice
            .audit
            .redaction_reasons
            .push(TranscriptRedactionReason::ProfileBudget);
    }
}

pub(super) fn truncate_transcript_attrs_for_budget(
    turn_id: &str,
    message_id: Option<&str>,
    attrs: &mut Vec<TranscriptAttrEnvelope>,
    limit: usize,
    view: TranscriptReplayView,
    redactions: &mut Vec<TranscriptRedactionReportItem>,
) -> bool {
    let original_len = attrs.len();
    if original_len <= limit {
        return false;
    }
    for attr in attrs.iter().skip(limit) {
        redactions.push(TranscriptRedactionReportItem {
            turn_id: turn_id.to_string(),
            message_id: message_id.map(str::to_string),
            host_ref_index: None,
            attr_id: Some(attr.attr_id.clone()),
            attr_key: Some(attr.key.clone()),
            reason: TranscriptRedactionReason::AttrValueBudget,
            source_authority: None,
            view,
        });
    }
    attrs.truncate(limit);
    true
}

pub(super) fn apply_transcript_lifecycle_budget(
    report: &mut CoreTranscriptLifecycleReport,
    budget: TranscriptGovernanceBudget,
) {
    let host_ref_limit = budget.host_refs_per_turn.max(1);
    if report.affected_host_refs.len() > host_ref_limit {
        for index in host_ref_limit..report.affected_host_refs.len() {
            report
                .host_ref_redactions
                .push(TranscriptRedactionReportItem {
                    turn_id: report
                        .affected_turn_ids
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "*".to_string()),
                    message_id: None,
                    host_ref_index: Some(index),
                    attr_id: None,
                    attr_key: None,
                    reason: TranscriptRedactionReason::ProfileBudget,
                    source_authority: None,
                    view: TranscriptReplayView::OperatorAudit,
                });
        }
        report.redacted_host_refs = report.redacted_host_refs.saturating_add(
            report
                .affected_host_refs
                .len()
                .saturating_sub(host_ref_limit),
        );
        report.affected_host_refs.truncate(host_ref_limit);
        report.profile_budget_applied = true;
    }
    let derived_ref_limit = budget.derived_refs_per_report.max(1);
    if report.derived_memory_refs.len() > derived_ref_limit {
        report.derived_memory_refs.truncate(derived_ref_limit);
        report.profile_budget_applied = true;
    }
    let redaction_limit = budget.redaction_items_per_page.max(1);
    if report.host_ref_redactions.len() > redaction_limit {
        report.host_ref_redactions.truncate(redaction_limit);
        report.profile_budget_applied = true;
    }
}

pub(super) fn sanitize_transcript_lifecycle_report_for_view(
    report: &mut CoreTranscriptLifecycleReport,
    view: TranscriptReplayView,
) {
    if report.affected_host_refs.is_empty() {
        return;
    }
    let turn_id = report
        .affected_turn_ids
        .first()
        .cloned()
        .unwrap_or_else(|| "*".to_string());
    let (host_refs, mut redactions, redacted_count) =
        filter_host_refs_for_transcript_view(&turn_id, &report.affected_host_refs, view);
    report.affected_host_refs = host_refs;
    report.redacted_host_refs = report.redacted_host_refs.saturating_add(redacted_count);
    report.host_ref_redactions.append(&mut redactions);
}

pub(super) fn apply_transcript_repair_budget(
    report: &mut CoreTranscriptRepairReport,
    budget: TranscriptGovernanceBudget,
) {
    let issue_limit = budget.repair_issues_per_report.max(1);
    if report.issues.len() > issue_limit {
        report.issues.truncate(issue_limit);
        report.profile_budget_applied = true;
    }
}

pub(super) fn transcript_redaction_reasons(
    redactions: &[TranscriptRedactionReportItem],
) -> Vec<TranscriptRedactionReason> {
    let mut reasons = Vec::new();
    for redaction in redactions {
        if !reasons.contains(&redaction.reason) {
            reasons.push(redaction.reason);
        }
    }
    reasons
}

pub(super) struct TranscriptBackedSessionStore {
    pub(super) fallback: Arc<dyn SessionStore>,
    pub(super) transcript_store: Arc<dyn ConversationTranscriptStore>,
    pub(super) key: ConversationKey,
    pub(super) mounted_subject_id: String,
    pub(super) view: TranscriptReplayView,
}

impl TranscriptBackedSessionStore {
    pub(super) fn load_transcript_messages(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<SessionMessage>>> {
        if limit == 0 {
            return Ok(Some(Vec::new()));
        }
        let slice = self.transcript_store.redacted_replay(
            &self.key,
            &self.mounted_subject_id,
            limit,
            self.view,
        )?;
        if slice.audit.source_turns == 0 {
            return Ok(None);
        }
        let mut messages = redacted_transcript_slice_to_session_messages(&slice);
        if messages.len() > limit {
            let keep_from = messages.len().saturating_sub(limit);
            messages = messages.split_off(keep_from);
        }
        Ok(Some(messages))
    }

    pub(super) fn load_transcript_records(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<SessionMessageRecord>>> {
        if limit == 0 {
            return Ok(Some(Vec::new()));
        }
        let slice = self.transcript_store.redacted_replay(
            &self.key,
            &self.mounted_subject_id,
            limit,
            self.view,
        )?;
        if slice.audit.source_turns == 0 {
            return Ok(None);
        }
        let mut records = redacted_transcript_slice_to_session_records(&slice, &self.key);
        if records.len() > limit {
            let keep_from = records.len().saturating_sub(limit);
            records = records.split_off(keep_from);
        }
        Ok(Some(records))
    }
}

pub(super) struct TranscriptKeyUnavailableSessionStore {
    pub(super) fallback: Arc<dyn SessionStore>,
    pub(super) reason: String,
}

impl TranscriptKeyUnavailableSessionStore {
    pub(super) fn unavailable<T>(&self) -> Result<T> {
        Err(Error::config(
            "conversation_transcript_key_unavailable",
            self.reason.clone(),
        ))
    }
}

impl SessionStore for TranscriptKeyUnavailableSessionStore {
    fn append(&self, chat_id: &str, role: &str, content: &str) -> Result<()> {
        self.fallback.append(chat_id, role, content)
    }

    fn append_batch(&self, chat_id: &str, messages: &[SessionMessage]) -> Result<()> {
        self.fallback.append_batch(chat_id, messages)
    }

    fn load_recent(&self, _chat_id: &str, _n: usize) -> Result<Vec<SessionMessage>> {
        self.unavailable()
    }

    fn load_recent_records(&self, _chat_id: &str, _n: usize) -> Result<Vec<SessionMessageRecord>> {
        self.unavailable()
    }

    fn message_count(&self, _chat_id: &str) -> Result<usize> {
        self.unavailable()
    }

    fn clear(&self, chat_id: &str) -> Result<()> {
        self.fallback.clear(chat_id)
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        self.unavailable()
    }

    fn delete(&self, chat_id: &str) -> Result<()> {
        self.fallback.delete(chat_id)
    }
}

impl SessionStore for TranscriptBackedSessionStore {
    fn append(&self, chat_id: &str, role: &str, content: &str) -> Result<()> {
        self.fallback.append(chat_id, role, content)
    }

    fn append_batch(&self, chat_id: &str, messages: &[SessionMessage]) -> Result<()> {
        self.fallback.append_batch(chat_id, messages)
    }

    fn load_recent(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessage>> {
        match self.load_transcript_messages(n)? {
            Some(messages) => Ok(messages),
            None => self.fallback.load_recent(chat_id, n),
        }
    }

    fn load_recent_records(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessageRecord>> {
        match self.load_transcript_records(n)? {
            Some(records) => Ok(records),
            None => self.fallback.load_recent_records(chat_id, n),
        }
    }

    fn message_count(&self, chat_id: &str) -> Result<usize> {
        match self.load_transcript_messages(usize::MAX)? {
            Some(messages) => Ok(messages.len()),
            None => self.fallback.message_count(chat_id),
        }
    }

    fn clear(&self, chat_id: &str) -> Result<()> {
        self.fallback.clear(chat_id)
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        self.fallback.list_chat_ids()
    }

    fn delete(&self, chat_id: &str) -> Result<()> {
        self.fallback.delete(chat_id)
    }
}

pub(super) fn redacted_transcript_slice_to_session_messages(
    slice: &bm_core::memory::RedactedTranscriptSlice,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for turn in &slice.turns {
        for message in &turn.input_messages {
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
        for entry in &turn.assistant_messages {
            let message = &entry.message;
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
    }
    messages
}

pub(super) fn redacted_transcript_slice_to_session_records(
    slice: &bm_core::memory::RedactedTranscriptSlice,
    key: &ConversationKey,
) -> Vec<SessionMessageRecord> {
    let mut records = Vec::new();
    for turn in &slice.turns {
        for message in &turn.input_messages {
            if let Some(content) = message.content.as_deref() {
                records.push(session_record_from_transcript_message(
                    key,
                    &turn.turn_id,
                    &turn.subject,
                    message,
                    content,
                ));
            }
        }
        for entry in &turn.assistant_messages {
            let message = &entry.message;
            if let Some(content) = message.content.as_deref() {
                records.push(session_record_from_transcript_message(
                    key,
                    &turn.turn_id,
                    &turn.subject,
                    message,
                    content,
                ));
            }
        }
    }
    records
}

pub(super) fn session_message_from_transcript_message(
    message: &bm_core::memory::RedactedTranscriptMessage,
    content: &str,
) -> SessionMessage {
    SessionMessage::new(
        message.message_id.clone(),
        message.role.clone(),
        content.to_string(),
        message.observed_at,
        message.observed_at,
        message.actor.speaker_id.clone(),
        message.actor.speaker_kind.clone(),
    )
}

pub(super) fn session_record_from_transcript_message(
    key: &ConversationKey,
    turn_id: &str,
    subject_id: &str,
    message: &bm_core::memory::RedactedTranscriptMessage,
    content: &str,
) -> SessionMessageRecord {
    let mut record =
        SessionMessageRecord::from(session_message_from_transcript_message(message, content));
    record.transcript_ref = Some(TranscriptEvidenceRef {
        memory_space_id: key.memory_space_id.clone(),
        channel_id: key.channel_id.clone(),
        conversation_id: key.conversation_id.clone(),
        turn_id: turn_id.to_string(),
        message_id: Some(message.message_id.clone()),
        subject_id: Some(subject_id.to_string()),
        authority: Some(message.authority),
    });
    record.perception_sources = message.perception_sources.clone();
    record
}

pub(super) fn plan_private_garden_derived_memory_ref_mutations(
    memory_space_id: &str,
    subject_id: &str,
    turn: &CanonicalTurnDelta,
    manifest: &[PrivateGardenGovernanceManifestEntry],
    now_secs: u64,
) -> Result<Vec<StoreMutation>> {
    if manifest.is_empty() {
        return Ok(Vec::new());
    }
    let conversation_id = turn
        .conversation
        .conversation_id
        .clone()
        .unwrap_or_else(|| turn.conversation.chat_id.clone());
    let source = TranscriptEvidenceRef {
        memory_space_id: memory_space_id.to_string(),
        channel_id: turn.conversation.channel.clone(),
        conversation_id,
        turn_id: turn.turn_id.clone(),
        message_id: None,
        subject_id: Some(subject_id.to_string()),
        authority: Some(MemoryEvidenceAuthority::PrivateGardenInternal),
    };
    manifest
        .iter()
        .map(|entry| {
            candidate_derived_memory_ref_mutation(
                DerivedMemoryPlane::PrivateGarden,
                &entry.store_key,
                subject_id,
                source.clone(),
                now_secs,
            )
        })
        .collect()
}

pub(super) fn plan_soul_handoff_derived_memory_ref_mutations(
    subject_id: &str,
    candidates: &[MemoryWriteCandidate],
    now_secs: u64,
) -> Result<Vec<StoreMutation>> {
    let mut mutations = Vec::new();
    for candidate in candidates {
        let target = candidate.governed_target().unwrap_or(&candidate.target);
        let surface = match target {
            MemoryCandidateTarget::Soul { surface } => surface.trim(),
            _ => continue,
        };
        if surface.is_empty() {
            continue;
        }
        let candidate_id = candidate.candidate_id.trim();
        let store_key = if candidate_id.is_empty() {
            format!("soul_handoff:{surface}")
        } else {
            format!("soul_handoff:{surface}:{candidate_id}")
        };
        for source in candidate_transcript_evidence_refs(candidate, subject_id) {
            mutations.push(candidate_derived_memory_ref_mutation(
                DerivedMemoryPlane::SoulCandidateHandoff,
                &store_key,
                subject_id,
                source,
                now_secs,
            )?);
        }
    }
    Ok(mutations)
}

pub(super) fn candidate_derived_memory_ref_mutation(
    plane: DerivedMemoryPlane,
    store_key: &str,
    subject_id: &str,
    source: TranscriptEvidenceRef,
    now_secs: u64,
) -> Result<StoreMutation> {
    let key = ConversationKey::new(
        source.memory_space_id.clone(),
        source.channel_id.clone(),
        source.conversation_id.clone(),
    )?;
    let derived = DerivedMemoryRef {
        plane,
        store_key: store_key.to_string(),
        subject_id: Some(subject_id.to_string()),
        source,
        created_at: now_secs,
    };
    validate_planned_derived_ref_matches_key(&key, &derived)?;
    let record_key = transcript_derived_ref_storage_key(&key, subject_id, &derived)?;
    Ok(StoreMutation::PutJson {
        namespace: "conversation_transcript_derived_ref".to_string(),
        key: record_key.clone(),
        value: serde_json::to_value(&derived).map_err(|error| {
            Error::config("conversation_transcript_derived_ref", error.to_string())
        })?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: "conversation_transcript_derived_ref".to_string(),
        record_key,
    })
}

pub(super) fn validate_planned_derived_ref_matches_key(
    key: &ConversationKey,
    derived: &DerivedMemoryRef,
) -> Result<()> {
    if derived.source.memory_space_id != key.memory_space_id
        || derived.source.channel_id != key.channel_id
        || derived.source.conversation_id != key.conversation_id
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref source does not match conversation key",
        ));
    }
    if derived.source.turn_id.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref turn_id must not be empty",
        ));
    }
    if derived.store_key.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref store_key must not be empty",
        ));
    }
    Ok(())
}

pub(super) fn transcript_derived_ref_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    derived: &DerivedMemoryRef,
) -> Result<String> {
    crate::store_internal::transcript_derived_ref_storage_key(key, mounted_subject_id, derived)
}

pub(super) fn memory_write_transaction_report(
    operation: &str,
    changed_count: usize,
    report: StoreMutationBatchReport,
    mutation_receipt: Option<MemoryMutationReceipt>,
    mutation_replayed: bool,
) -> MemoryWriteTransactionReport {
    let committed_mutations = report.mutations;
    MemoryWriteTransactionReport {
        transaction_id: report.transaction_id,
        operation: operation.to_string(),
        planned_mutations: committed_mutations,
        committed_mutations,
        event_ids: report.event_ids,
        budget_report: report.budget_report,
        changed_count,
        partial_write: false,
        mutation_receipt,
        mutation_replayed,
    }
}

pub(super) struct MemoryLongTermExtractionTransactionPlan {
    pub(super) changed: usize,
    pub(super) shared_fact_governance: Option<SharedMemoryWriteOutcome>,
    pub(super) mutations: Vec<StoreMutation>,
    pub(super) preconditions: Vec<StoreJsonPrecondition>,
}

pub(super) struct LongTermMemoryRefreshTransactionContext<'a> {
    pub(super) admitted_turn: Option<&'a TranscriptTurnRecord>,
    pub(super) chat_id: &'a str,
    pub(super) pressure: PressureLevel,
    pub(super) profile: MemoryProfile,
    pub(super) strict_model_contract: bool,
    pub(super) memory_store: &'a dyn bm_core::memory::MemoryStore,
    pub(super) session_store: &'a dyn SessionStore,
    pub(super) session_summary_store: &'a dyn bm_core::memory::SessionSummaryStore,
    pub(super) long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub(super) extraction_state_store: &'a dyn bm_core::memory::LongTermMemoryExtractionStateStore,
    pub(super) turn_ledger_store: &'a dyn bm_core::memory::TurnLedgerStore,
    pub(super) skill_storage: &'a dyn SkillStorage,
    pub(super) draft_admission_policy: Option<&'a dyn LongTermMemoryDraftAdmissionPolicy>,
}

#[derive(Clone)]
pub(super) enum PlanningLongTermVersionIntent {
    Create {
        after: Box<LongTermMemoryEntry>,
    },
    Advance {
        before: Box<LongTermMemoryEntry>,
        after: Box<LongTermMemoryEntry>,
        transition: Box<PlanningLongTermTransitionIntent>,
    },
    Terminal {
        before: Box<LongTermMemoryEntry>,
        transition: Box<PlanningLongTermTransitionIntent>,
    },
}

#[derive(Clone)]
pub(super) struct PlanningLongTermTransitionIntent {
    pub(super) revision_id: String,
    pub(super) operation: bm_core::memory::LongTermControlOperation,
    pub(super) basis: bm_core::memory::LongTermTransitionBasis,
    pub(super) invalidation_reason_code: Option<bm_core::memory::LongTermInvalidationReasonCode>,
    pub(super) reason: String,
    pub(super) actor_subject_id: Option<String>,
    pub(super) human_confirmation_authority:
        Option<bm_core::memory::LongTermMemoryHumanConfirmationAuthority>,
    pub(super) created_at: u64,
    pub(super) governed_evidence_refs: Vec<bm_core::memory::GovernedOwnerRevisionRef>,
}

pub(super) fn validated_planning_actor_subject_id(actor_subject_id: &str) -> Result<String> {
    let trimmed = actor_subject_id.trim();
    if trimmed.is_empty() || actor_subject_id != trimmed {
        return Err(Error::config(
            "long_term_version_plan",
            "runtime long-term transition requires an exact scoped actor subject",
        ));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validated_planning_transition_actor_subject_id(
    expected_actor_subject_id: &str,
    transition_actor_subject_id: Option<&str>,
) -> Result<String> {
    let expected = validated_planning_actor_subject_id(expected_actor_subject_id)?;
    let actual = transition_actor_subject_id
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "runtime long-term transition requires an exact scoped actor subject",
            )
        })
        .and_then(validated_planning_actor_subject_id)?;
    if actual != expected {
        return Err(Error::config(
            "long_term_version_plan",
            "runtime long-term transition actor differs from the scoped runtime actor",
        ));
    }
    Ok(actual)
}

impl PlanningLongTermTransitionIntent {
    pub(super) fn refresh(
        before: &LongTermMemoryEntry,
        after: &LongTermMemoryEntry,
        reason: &str,
        actor_subject_id: &str,
    ) -> Self {
        Self {
            revision_id: format!(
                "refresh:{}:{}",
                before.id,
                after
                    .owner_revision
                    .max(before.owner_revision.saturating_add(1))
            ),
            operation: bm_core::memory::LongTermControlOperation::Refresh,
            basis: bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                authoritative_sources: Vec::new(),
            },
            invalidation_reason_code: None,
            reason: reason.to_string(),
            actor_subject_id: Some(actor_subject_id.to_string()),
            human_confirmation_authority: None,
            created_at: after.updated_at.max(after.observed_at).max(1),
            governed_evidence_refs: Vec::new(),
        }
    }

    pub(super) fn delete(
        before: &LongTermMemoryEntry,
        reason: &str,
        actor_subject_id: &str,
    ) -> Self {
        Self {
            revision_id: format!("delete:{}:{}", before.id, before.owner_revision),
            operation: bm_core::memory::LongTermControlOperation::Delete,
            basis: bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                authoritative_sources: Vec::new(),
            },
            invalidation_reason_code: None,
            reason: reason.to_string(),
            actor_subject_id: Some(actor_subject_id.to_string()),
            human_confirmation_authority: None,
            created_at: before.updated_at.max(before.observed_at).saturating_add(1),
            governed_evidence_refs: Vec::new(),
        }
    }

    pub(super) fn bind_scope(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        before: &LongTermMemoryEntry,
        after: Option<&LongTermMemoryEntry>,
    ) -> Result<bm_core::memory::LongTermMemoryControlRevisionIntent> {
        if self.operation == bm_core::memory::LongTermControlOperation::Invalidate {
            return bm_core::memory::LongTermMemoryControlRevisionIntent::for_invalidation(
                self.revision_id.clone(),
                before,
                self.invalidation_reason_code.ok_or_else(|| {
                    Error::config(
                        "long_term_version_plan",
                        "invalidate requires a typed reason code",
                    )
                })?,
                self.reason.clone(),
                mounted_subject_id.to_string(),
                self.actor_subject_id.clone().ok_or_else(|| {
                    Error::config("long_term_version_plan", "invalidate requires an actor")
                })?,
                memory_space_id,
                self.created_at,
                self.governed_evidence_refs.clone(),
            );
        }
        let mut intent = bm_core::memory::LongTermMemoryControlRevisionIntent::for_owner_change(
            self.revision_id.clone(),
            self.operation,
            before,
            after,
            self.reason.clone(),
            mounted_subject_id.to_string(),
            self.actor_subject_id.clone(),
            memory_space_id,
            self.created_at,
            self.governed_evidence_refs.clone(),
        )?;
        intent.basis = self.basis.clone();
        intent.validate_contract()?;
        Ok(intent)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind_version(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        before: &LongTermMemoryEntry,
        after: Option<&LongTermMemoryEntry>,
        head: &LongTermMemoryHeadManifest,
        materials: &[LongTermMemoryVersionMaterial],
        transitions: &[bm_core::memory::GovernedOwnerTransition],
        max_retained_revisions_per_owner: usize,
    ) -> Result<bm_core::memory::BoundVersionMutation> {
        let control_revision_intent =
            self.bind_scope(memory_space_id, mounted_subject_id, before, after)?;
        let snapshot = bm_core::memory::LongTermVersionOwnerSnapshot {
            head: head.clone(),
            retained_materials: materials
                .iter()
                .filter(|material| material.owner_ref == head.owner_ref)
                .cloned()
                .collect(),
            transitions: transitions
                .iter()
                .filter(|transition| transition.predecessor.owner_ref == head.owner_ref)
                .cloned()
                .collect(),
        };
        bm_core::memory::bind_long_term_version_mutation(
            bm_core::memory::LongTermMemoryVersionMutationIntent {
                control_revision_intent,
                successor_projection: after.cloned(),
                human_confirmation_authority: self.human_confirmation_authority.clone(),
                audit_transaction_id: "pending".to_string(),
            },
            &snapshot,
            bm_core::memory::LongTermVersionRetentionLease::try_new(
                max_retained_revisions_per_owner,
            )?,
        )
    }

    pub(super) fn from_core(
        intent: &bm_core::memory::LongTermMemoryControlRevisionIntent,
        expected_actor_subject_id: &str,
        human_confirmation_authority: Option<
            &bm_core::memory::LongTermMemoryHumanConfirmationAuthority,
        >,
    ) -> Result<Self> {
        let actor_subject_id = validated_planning_transition_actor_subject_id(
            expected_actor_subject_id,
            intent.actor_subject_id.as_deref(),
        )?;
        let human_confirmation_authority = match human_confirmation_authority {
            Some(authority)
                if intent.operation == bm_core::memory::LongTermControlOperation::Correct
                    && authority.actor_subject_id() == actor_subject_id
                    && authority.memory_space_id() == intent.memory_space_id =>
            {
                Some(authority.clone())
            }
            Some(_) => {
                return Err(Error::config(
                    "long_term_human_confirmation_authority",
                    "human confirmation authority must bind the exact Correct transition actor",
                ));
            }
            None => None,
        };
        Ok(Self {
            revision_id: intent.revision_id.clone(),
            operation: intent.operation,
            basis: intent.basis.clone(),
            invalidation_reason_code: intent.invalidation_reason_code,
            reason: intent.reason.clone(),
            actor_subject_id: Some(actor_subject_id),
            human_confirmation_authority,
            created_at: intent.created_at,
            governed_evidence_refs: intent.governed_evidence_refs.clone(),
        })
    }
}

impl PlanningLongTermVersionIntent {
    pub(super) fn current_projection(&self) -> Option<&LongTermMemoryEntry> {
        match self {
            Self::Create { after } | Self::Advance { after, .. } => Some(after.as_ref()),
            Self::Terminal { .. } => None,
        }
    }
}

pub(super) fn checked_next_persisted_revision(current: u64, owner: &'static str) -> Result<u64> {
    current.checked_add(1).ok_or_else(|| {
        Error::config(
            "governed_revision_overflow",
            format!("{owner} revision exhausted"),
        )
    })
}

#[cfg(test)]
mod persisted_revision_tests {
    use super::super::{
        checked_next_persisted_revision, validated_planning_actor_subject_id,
        validated_planning_transition_actor_subject_id,
    };

    #[test]
    fn persisted_revision_increment_is_checked() {
        assert_eq!(
            checked_next_persisted_revision(0, "fixture").expect("zero advances to one"),
            1
        );
        assert_eq!(
            checked_next_persisted_revision(1, "fixture").expect("one advances to two"),
            2
        );
        let error = checked_next_persisted_revision(u64::MAX, "fixture")
            .expect_err("maximum revision must fail closed");
        assert_eq!(error.stage(), "governed_revision_overflow");
    }

    #[test]
    fn planning_transition_actor_is_required_and_exact() {
        assert_eq!(
            validated_planning_actor_subject_id("subject:human").expect("exact actor"),
            "subject:human"
        );
        assert_eq!(
            validated_planning_transition_actor_subject_id("subject:human", Some("subject:human"),)
                .expect("matching transition actor"),
            "subject:human"
        );
        for invalid in ["", " ", " subject:human", "subject:human "] {
            let error = validated_planning_actor_subject_id(invalid)
                .expect_err("invalid actor must fail before planning");
            assert_eq!(error.stage(), "long_term_version_plan");
        }
        let error = validated_planning_transition_actor_subject_id("subject:human", None)
            .expect_err("a missing transition actor must fail closed");
        assert_eq!(error.stage(), "long_term_version_plan");
        let error = validated_planning_transition_actor_subject_id(
            "subject:human",
            Some("subject:other-human"),
        )
        .expect_err("a nonempty different actor must fail closed");
        assert_eq!(error.stage(), "long_term_version_plan");
    }

    #[test]
    fn btree_map_value_sizes_stay_within_xtensa_node_offset_budget() {
        use std::mem::size_of;

        use super::super::{
            GovernedEvidenceDocument, LongTermMemoryEntry, MaterializedLongTermRecallState,
            MemoryFacetIndexDoc, PlanningLongTermVersionIntent,
        };
        use crate::store_internal::recall_read::{
            MaterializedAgentToolExperienceScopeClosure, MaterializedLongTermOwnerClosure,
            MaterializedRuntimeSkillScopeClosure,
        };

        // Xtensa 12-bit movi signed immediate ceiling is 2047 bytes; BTreeMap
        // InternalNode packs 11 keys + 11 values inline before `edges`, so
        // keeping `size_of::<V>() <= 128` guarantees node offsets stay well
        // below 2048 bytes on both 32-bit and 64-bit targets.
        assert!(size_of::<PlanningLongTermVersionIntent>() <= 32);
        assert!(size_of::<Option<Box<LongTermMemoryEntry>>>() <= 16);
        assert!(size_of::<MaterializedLongTermRecallState>() <= 32);
        assert!(size_of::<Option<Box<MemoryFacetIndexDoc>>>() <= 16);
        assert!(size_of::<Option<Box<GovernedEvidenceDocument>>>() <= 16);
        assert!(size_of::<MaterializedLongTermOwnerClosure>() <= 128);
        assert!(size_of::<MaterializedRuntimeSkillScopeClosure>() <= 128);
        assert!(size_of::<MaterializedAgentToolExperienceScopeClosure>() <= 128);
    }
}

pub(super) struct PlanningLongTermMemoryStore<'a> {
    pub(super) base: &'a dyn LongTermMemoryReadStore,
    pub(super) actor_subject_id: Option<String>,
    pub(super) sources: LongTermSourceContext<'a>,
    pub(super) source_preconditions: Mutex<Vec<StoreJsonPrecondition>>,
    pub(super) factual_authorities: Mutex<BTreeMap<String, Vec<TranscriptEvidenceRef>>>,
    pub(super) changes: Mutex<BTreeMap<String, PlanningLongTermVersionIntent>>,
    pub(super) read_set: Mutex<BTreeMap<String, Option<Box<LongTermMemoryEntry>>>>,
    pub(super) complete_snapshot_read: Mutex<bool>,
}
