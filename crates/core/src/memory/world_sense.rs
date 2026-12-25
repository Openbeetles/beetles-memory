//! 世界感知层：把当前外部处境压缩成可持续的世界感觉。

use crate::bus::IngressKind;
use crate::compact_runtime::digest::DeterministicSha256;
use crate::error::Result;
use crate::llm::{LlmClient, LlmHttpClient, Message, ToolChoicePolicy};
use crate::orchestrator::PressureLevel;
use crate::reminder::ReminderItem;
use crate::task::{TaskPriority, TaskQuery, TaskStatus, TaskStore};
use crate::util::{scrub_credentials, truncate_content_to_max};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::Write as _;

use super::{
    llm_json::{get_object_text, parse_llm_json_payload, LlmJsonPayload},
    memory_policy, relationship_scope_id, render_autonomy_strategy_block,
    render_execution_state_block, render_self_continuity_block, whole_record_lease_advanced,
    AutonomyStrategy, AutonomyStrategyStore, ExecutionState, ExecutionStateStore, MemoryProfile,
    PerceptionView, RemindAtStore, SelfContinuity, SelfContinuityStore, SessionMessage,
    SessionStore, SessionSummaryStore, UserLocalTimeContext, WorldSensePolicy, WorldSenseStore,
};

pub const WORLD_SENSE_SYSTEM_PROMPT: &str = "You maintain the subject's private world-sense layer. Return JSON only: either null or one object with fields current_scene, body_state, social_field, world_changes, external_focus. Describe the current outer situation and what deserves attention. Device telemetry is operating context, not a physical body or identity; summarize any actionable limitation without counters, implementation terms, or invented sensations. Do not write self-model, inner-life drift, or transcript summary. Keep it compact and situational.";

const WORLD_SENSE_FIELD_MAX_CHARS: usize = 220;
pub const WORLD_SENSE_TOTAL_CHAR_LIMIT: usize = WORLD_SENSE_FIELD_MAX_CHARS * 5;
const WORLD_TASK_QUERY_LIMIT: usize = 50;
const WORLD_REMINDER_PREVIEW_LIMIT: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEnvironmentSnapshot {
    pub network_online: Option<bool>,
    pub host_user_idle_secs: Option<u64>,
    pub host_active_tasks: Option<u32>,
    pub inbound_depth: Option<u32>,
    pub outbound_depth: Option<u32>,
    pub audio_recording: Option<bool>,
    pub audio_playing: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSnapshot {
    /// UTC instant used for duration/due comparisons, never rendered as local time.
    pub now_secs: u64,
    /// Metadata-only current sense views. Raw media belongs to the SDK's governed RAM owner.
    pub perceptions: Vec<PerceptionView>,
    pub user_local_time: Option<UserLocalTimeContext>,
    pub interaction_mode: String,
    pub activity_rhythm: String,
    pub situational_pull: String,
    pub resource_tension: String,
    pub pressure: Option<PressureLevel>,
    pub memory_available_bytes: Option<u64>,
    pub storage_used_bytes: Option<u64>,
    pub storage_total_bytes: Option<u64>,
    pub network_online: Option<bool>,
    pub host_user_idle_secs: Option<u64>,
    pub active_agent_tasks: Option<u32>,
    pub inbound_depth: Option<u32>,
    pub outbound_depth: Option<u32>,
    pub audio_recording: Option<bool>,
    pub audio_playing: Option<bool>,
    pub source_channel: String,
    pub open_tasks: usize,
    pub in_progress_tasks: usize,
    pub due_tasks: usize,
    pub high_priority_tasks: usize,
    pub upcoming_reminders: usize,
    pub next_reminder_at: u64,
    /// Age of a verified turn in this channel and chat. None makes no activity claim.
    pub conversation_idle_secs: Option<u64>,
    /// Age of a known autonomy run, independent of user and host activity.
    pub autonomy_idle_secs: Option<u64>,
    pub system_event_watermark: Option<super::SystemEventWatermark>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorldSense {
    #[serde(default)]
    pub current_scene: String,
    #[serde(default)]
    pub body_state: String,
    #[serde(default)]
    pub social_field: String,
    #[serde(default)]
    pub world_changes: String,
    #[serde(default)]
    pub external_focus: String,
    #[serde(default)]
    pub source_fingerprint: u64,
    #[serde(default)]
    pub updated_at: u64,
}

impl WorldSense {
    pub fn is_meaningful(&self) -> bool {
        !self.current_scene.trim().is_empty()
            || !self.body_state.trim().is_empty()
            || !self.social_field.trim().is_empty()
            || !self.world_changes.trim().is_empty()
            || !self.external_focus.trim().is_empty()
    }
}

#[derive(Clone, Copy)]
pub struct WorldSnapshotContext<'a> {
    pub chat_id: &'a str,
    pub source_channel: &'a str,
    pub now_secs: u64,
    pub user_local_time: Option<&'a UserLocalTimeContext>,
    pub self_continuity: Option<&'a SelfContinuity>,
    /// Frozen, governed source views selected by the caller for this operation.
    pub perceptions: &'a [PerceptionView],
    pub resource_snapshot: Option<&'a crate::resource::RuntimeResourceSnapshot>,
    pub host_environment: Option<&'a HostEnvironmentSnapshot>,
    pub system_event_watermark: Option<super::SystemEventWatermark>,
    pub remind_store: &'a dyn RemindAtStore,
    pub task_store: &'a dyn TaskStore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldSenseRefreshInput<'a> {
    pub mounted_subject_id: &'a str,
    pub chat_id: &'a str,
    pub ingress: IngressKind,
    pub channel: &'a str,
    pub user_content: &'a str,
    pub reply_content: &'a str,
    pub pressure: PressureLevel,
    pub tool_calls: u32,
    pub now_secs: u64,
}

pub struct WorldSenseRefreshContext<'a> {
    pub session_store: &'a dyn SessionStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub execution_state_store: &'a dyn ExecutionStateStore,
    pub self_continuity_store: &'a dyn SelfContinuityStore,
    pub autonomy_strategy_store: &'a dyn AutonomyStrategyStore,
    pub world_sense_store: &'a dyn WorldSenseStore,
    pub remind_store: &'a dyn RemindAtStore,
    pub task_store: &'a dyn TaskStore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorldSenseRefreshOutcome {
    Skipped,
    Updated,
    Cleared,
}

impl WorldSensePolicy {
    pub(crate) fn should_refresh(
        self,
        input: WorldSenseRefreshInput<'_>,
        has_existing: bool,
    ) -> bool {
        if input.ingress != IngressKind::User || input.channel == "cron" {
            return false;
        }
        if input.pressure != PressureLevel::Normal {
            return false;
        }
        let user = input.user_content.trim();
        let reply = input.reply_content.trim();
        if user.is_empty() || reply.is_empty() {
            return false;
        }
        if input.tool_calls > 0 {
            return true;
        }
        let user_chars = user.chars().count();
        let reply_chars = reply.chars().count();
        let combined = user_chars.saturating_add(reply_chars);
        let substantive = user_chars >= self.substantive_user_chars
            || reply_chars >= self.substantive_reply_chars
            || combined >= self.substantive_combined_chars
            || user.contains('\n')
            || reply.contains('\n');
        substantive || has_existing
    }
}

pub(crate) fn load_world_snapshot_reminders(
    ctx: WorldSnapshotContext<'_>,
) -> Result<Vec<ReminderItem>> {
    let source_channel = normalize_channel(ctx.source_channel);
    if source_channel.is_empty() {
        return Ok(Vec::new());
    }
    ctx.remind_store.list_upcoming(
        source_channel.as_ref(),
        ctx.chat_id,
        ctx.now_secs,
        WORLD_REMINDER_PREVIEW_LIMIT,
    )
}

pub(crate) fn load_world_snapshot_tasks(
    ctx: WorldSnapshotContext<'_>,
) -> Result<Vec<crate::task::TaskItem>> {
    let source_channel = normalize_channel(ctx.source_channel);
    if source_channel.is_empty() {
        return Ok(Vec::new());
    }
    ctx.task_store.list(
        source_channel.as_ref(),
        ctx.chat_id,
        TaskQuery {
            include_completed: false,
            limit: WORLD_TASK_QUERY_LIMIT,
            ..TaskQuery::default()
        },
    )
}

pub(crate) fn build_world_snapshot_from_commitments(
    ctx: WorldSnapshotContext<'_>,
    reminders: &[ReminderItem],
    tasks: &[crate::task::TaskItem],
) -> Result<WorldSnapshot> {
    if let Some(local_time) = ctx.user_local_time {
        local_time.validate_for_epoch(ctx.now_secs)?;
    }
    if ctx.perceptions.len() > super::perception::MAX_WORLD_PERCEPTION_VIEWS {
        return Err(crate::error::Error::invalid_input(
            "world_snapshot_perceptions",
            "too many current perception views",
        ));
    }
    for perception in ctx.perceptions {
        perception.validate_contract()?;
    }
    let live_resource = ctx.resource_snapshot.filter(|snap| {
        snap.source != crate::resource::RuntimeResourceProbeSource::Unavailable && !snap.stale
    });
    let pressure = live_resource.map(|r| r.pressure);
    let memory_available_bytes =
        live_resource.and_then(|r| r.memory_available_bytes.or(r.internal_heap_free_bytes));
    let storage_total_bytes = live_resource.and_then(|r| r.storage_total_bytes);
    let storage_used_bytes =
        live_resource.and_then(
            |r| match (r.storage_total_bytes, r.storage_available_bytes) {
                (Some(total), Some(avail)) => Some(total.saturating_sub(avail)),
                _ => None,
            },
        );
    let host_env = ctx.host_environment;
    let network_online = host_env.and_then(|env| env.network_online);
    let host_user_idle_secs = host_env.and_then(|env| env.host_user_idle_secs);
    let active_agent_tasks = host_env.and_then(|env| env.host_active_tasks);
    let inbound_depth = host_env.and_then(|env| env.inbound_depth);
    let outbound_depth = host_env.and_then(|env| env.outbound_depth);
    let audio_recording = host_env.and_then(|env| env.audio_recording);
    let audio_playing = host_env.and_then(|env| env.audio_playing);

    let source_channel = normalize_channel(ctx.source_channel).to_string();
    let open_tasks = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Open)
        .count();
    let in_progress_tasks = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::InProgress)
        .count();
    let due_tasks = tasks
        .iter()
        .filter(|task| task.due_at_unix_secs > 0 && task.due_at_unix_secs <= ctx.now_secs)
        .count();
    let high_priority_tasks = tasks
        .iter()
        .filter(|task| task.priority == TaskPriority::High)
        .count();
    // Continuity is subject-wide. A turn elsewhere cannot establish a live exchange here.
    let conversation_idle_secs = ctx
        .self_continuity
        .filter(|c| {
            !source_channel.is_empty()
                && !ctx.chat_id.trim().is_empty()
                && c.last_user_channel == source_channel
                && c.last_user_chat_id == ctx.chat_id.trim()
        })
        .and_then(|c| observed_age(ctx.now_secs, c.last_user_turn_at));
    let autonomy_idle_secs = ctx
        .self_continuity
        .and_then(|c| observed_age(ctx.now_secs, c.last_autonomy_run_at));
    let interaction_mode = describe_interaction_mode(
        source_channel.as_str(),
        conversation_idle_secs,
        autonomy_idle_secs,
    )
    .to_string();
    let activity_rhythm = describe_activity_rhythm(
        conversation_idle_secs,
        host_user_idle_secs,
        autonomy_idle_secs,
        active_agent_tasks,
        reminders.len(),
        due_tasks,
        in_progress_tasks,
    )
    .to_string();
    let situational_pull = describe_situational_pull(
        source_channel.as_str(),
        conversation_idle_secs,
        due_tasks,
        high_priority_tasks,
        reminders.first().map(|item| item.at_unix_secs).unwrap_or(0),
        ctx.now_secs,
    )
    .to_string();
    let resource_tension = describe_resource_tension(
        pressure,
        memory_available_bytes,
        storage_used_bytes,
        storage_total_bytes,
        inbound_depth,
        outbound_depth,
    )
    .to_string();
    Ok(WorldSnapshot {
        now_secs: ctx.now_secs,
        perceptions: ctx.perceptions.to_vec(),
        user_local_time: ctx.user_local_time.cloned(),
        interaction_mode,
        activity_rhythm,
        situational_pull,
        resource_tension,
        pressure,
        memory_available_bytes,
        storage_used_bytes,
        storage_total_bytes,
        network_online,
        host_user_idle_secs,
        active_agent_tasks,
        inbound_depth,
        outbound_depth,
        audio_recording,
        audio_playing,
        source_channel,
        open_tasks,
        in_progress_tasks,
        due_tasks,
        high_priority_tasks,
        upcoming_reminders: reminders.len(),
        next_reminder_at: reminders.first().map(|item| item.at_unix_secs).unwrap_or(0),
        conversation_idle_secs,
        autonomy_idle_secs,
        system_event_watermark: ctx.system_event_watermark,
    })
}

pub fn build_world_snapshot(ctx: WorldSnapshotContext<'_>) -> Result<WorldSnapshot> {
    let reminders = load_world_snapshot_reminders(ctx)?;
    let tasks = load_world_snapshot_tasks(ctx)?;
    build_world_snapshot_from_commitments(ctx, &reminders, &tasks)
}

pub fn render_world_snapshot_block(snapshot: &WorldSnapshot, max_len: usize) -> Option<String> {
    render_world_snapshot_context(snapshot, max_len, true)
}

/// Render only the subject's actionable situation. Raw device counters remain
/// available to governance and world-sense refresh, never as a claimed body.
/// The clock is rendered once by the SDK with an indivisible line budget.
pub(crate) fn render_world_snapshot_context_without_clock(
    snapshot: &WorldSnapshot,
    max_len: usize,
) -> Option<String> {
    let mut observations = Vec::new();
    match snapshot.interaction_mode.as_str() {
        "recent_voice_exchange" => observations.push("There was recent voice activity."),
        "live_exchange" => observations.push("I am in an active conversation."),
        "paused_exchange" => observations.push("Our conversation has paused for a while."),
        "stale_thread_watch" => observations.push("Our conversation has been quiet for a while."),
        _ => {}
    }
    match snapshot.situational_pull.as_str() {
        "time_sensitive" => observations.push("I have a time-sensitive commitment to attend to."),
        "task_followthrough" => observations.push("I have an important task to follow through."),
        _ => {}
    }
    match snapshot.resource_tension.as_str() {
        "tight" => {
            observations.push("My current operating resources are limited; I should stay focused.")
        }
        "guarded" => observations.push("I should use my current operating resources carefully."),
        _ => {}
    }
    let rendered = observations.join(" ");
    (!rendered.is_empty() && rendered.chars().count() <= max_len).then_some(rendered)
}

fn render_world_snapshot_context(
    snapshot: &WorldSnapshot,
    max_len: usize,
    include_clock: bool,
) -> Option<String> {
    if max_len == 0 {
        return None;
    }
    let mut out = String::with_capacity(max_len.min(640));
    out.push_str("## World Snapshot\n");
    if include_clock {
        let local_time = snapshot
            .user_local_time
            .as_ref()
            .filter(|time| time.validate_for_epoch(snapshot.now_secs).is_ok());
        if let Some(time) = local_time {
            let time_line = format!(
                "User-local time: {} {}. Local day phase: {}.\n",
                time.format_local_datetime(),
                time.local_weekday(),
                describe_day_phase(time.local_hour())
            );
            // A time without its zone is misleading. Omit the whole clock line
            // when it cannot fit; later truncation affects non-clock details only.
            if out
                .chars()
                .count()
                .saturating_add(time_line.chars().count())
                <= max_len
            {
                out.push_str(&time_line);
            }
        }
    }
    let mut derived_parts = vec![
        format!("interaction_mode={}", snapshot.interaction_mode),
        format!("activity_rhythm={}", snapshot.activity_rhythm),
        format!("situational_pull={}", snapshot.situational_pull),
    ];
    if !snapshot.resource_tension.is_empty() {
        derived_parts.push(format!("resource_tension={}", snapshot.resource_tension));
    }
    let _ = writeln!(out, "Derived state: {}.", derived_parts.join(", "));

    let mut device_parts = Vec::new();
    if let Some(pressure) = snapshot.pressure {
        device_parts.push(format!("pressure={pressure:?}"));
    }
    if let Some(online) = snapshot.network_online {
        device_parts.push(format!("network_online={online}"));
    }
    if let Some(mem_bytes) = snapshot.memory_available_bytes {
        device_parts.push(format!("mem_available_kb={}", mem_bytes / 1024));
    }
    if let Some(recording) = snapshot.audio_recording {
        device_parts.push(format!("audio_recording={recording}"));
    }
    if let Some(playing) = snapshot.audio_playing {
        device_parts.push(format!("audio_playing={playing}"));
    }
    if !device_parts.is_empty() {
        let _ = writeln!(out, "Device/body: {}.", device_parts.join(", "));
    }

    let mut load_parts = Vec::new();
    if let Some(tasks) = snapshot.active_agent_tasks {
        load_parts.push(format!("agent_tasks={tasks}"));
    }
    if let Some(depth) = snapshot.inbound_depth {
        load_parts.push(format!("inbound_depth={depth}"));
    }
    if let Some(depth) = snapshot.outbound_depth {
        load_parts.push(format!("outbound_depth={depth}"));
    }
    if let (Some(used), Some(total)) = (snapshot.storage_used_bytes, snapshot.storage_total_bytes) {
        load_parts.push(format!("storage={} / {} KB", used / 1024, total / 1024));
    }
    if !load_parts.is_empty() {
        let _ = writeln!(out, "Runtime load: {}.", load_parts.join(", "));
    }
    if !snapshot.source_channel.is_empty() {
        let _ = writeln!(
            out,
            "Interaction field: channel={}.",
            snapshot.source_channel
        );
    }
    let mut activity = [
        ("conversation_idle_secs", snapshot.conversation_idle_secs),
        ("autonomy_idle_secs", snapshot.autonomy_idle_secs),
        ("host_user_idle_secs", snapshot.host_user_idle_secs),
        (
            "latest_system_event_age_secs",
            snapshot
                .system_event_watermark
                .and_then(|event| observed_age(snapshot.now_secs, event.observed_at)),
        ),
    ]
    .into_iter()
    .filter_map(|(name, age)| age.map(|secs| (name, secs)));
    if let Some((name, secs)) = activity.next() {
        let _ = write!(out, "Recent activity: {name}={secs}");
        for (name, secs) in activity {
            let _ = write!(out, ", {name}={secs}");
        }
        out.push_str(".\n");
    }
    let next_reminder = if snapshot.next_reminder_at != 0 {
        format!(
            ", next_reminder_in_secs={}",
            snapshot.next_reminder_at.saturating_sub(snapshot.now_secs)
        )
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "Task/reminder field: open_tasks={}, in_progress_tasks={}, due_tasks={}, high_priority_tasks={}, upcoming_reminders={}{}.",
        snapshot.open_tasks,
        snapshot.in_progress_tasks,
        snapshot.due_tasks,
        snapshot.high_priority_tasks,
        snapshot.upcoming_reminders,
        next_reminder
    );
    let capped = truncate_content_to_max(out.trim_end(), max_len).into_owned();
    (!capped.trim().is_empty()).then_some(capped)
}

pub fn render_world_sense_block(world_sense: &WorldSense, max_len: usize) -> Option<String> {
    let normalized = normalize_world_sense(world_sense.clone(), world_sense.updated_at)?;
    let mut out = String::with_capacity(max_len.min(640));
    out.push_str("## World Sense\n");
    out.push_str("Previously observed situational impression; not the current clock or proof of a physical location. User-local runtime time takes precedence over remembered time descriptions.\n");
    if !normalized.current_scene.is_empty() {
        let _ = writeln!(out, "Observed situation: {}", normalized.current_scene);
    }
    if !normalized.body_state.is_empty() {
        let _ = writeln!(out, "Body state: {}", normalized.body_state);
    }
    if !normalized.social_field.is_empty() {
        let _ = writeln!(out, "Social field: {}", normalized.social_field);
    }
    if !normalized.world_changes.is_empty() {
        let _ = writeln!(out, "World changes: {}", normalized.world_changes);
    }
    if !normalized.external_focus.is_empty() {
        let _ = writeln!(out, "External focus: {}", normalized.external_focus);
    }
    let capped = truncate_content_to_max(out.trim_end(), max_len).into_owned();
    (!capped.trim().is_empty()).then_some(capped)
}

/// The prior situational impression may inform a reply, but its unverified
/// `body_state` cannot establish embodiment in the foreground projection.
pub(crate) fn render_world_sense_subject_context(
    world_sense: &WorldSense,
    max_len: usize,
) -> Option<String> {
    let normalized = normalize_world_sense(world_sense.clone(), world_sense.updated_at)?;
    let mut observations = Vec::new();
    for value in [
        normalized.current_scene.as_str(),
        normalized.social_field.as_str(),
        normalized.world_changes.as_str(),
        normalized.external_focus.as_str(),
    ] {
        if !value.trim().is_empty() {
            observations.push(format!(
                "I notice {}.",
                value.trim_end_matches(&['.', '。'][..])
            ));
        }
    }
    let mut rendered = String::new();
    for observation in observations {
        let separator = usize::from(!rendered.is_empty());
        if rendered.chars().count() + separator + observation.chars().count() > max_len {
            break;
        }
        if separator != 0 {
            rendered.push(' ');
        }
        rendered.push_str(&observation);
    }
    (!rendered.is_empty()).then_some(rendered)
}

pub fn world_snapshot_fingerprint(snapshot: &WorldSnapshot) -> u64 {
    let mut hasher = DeterministicSha256::with_domain("world_snapshot_v1");
    match snapshot.user_local_time.as_ref() {
        Some(time) => {
            hasher.write_bool(true);
            let (year, month, day, hour) = time.local_date_hour();
            hasher.write_i32(year);
            hasher.write_u32(month);
            hasher.write_u32(day);
            hasher.write_u32(hour);
            hasher.write_i32(time.utc_offset_seconds());
            hasher.write_str(time.time_zone());
        }
        None => hasher.write_bool(false),
    }
    hasher.write_str(&snapshot.interaction_mode);
    hasher.write_str(&snapshot.activity_rhythm);
    hasher.write_str(&snapshot.situational_pull);
    hasher.write_str(&snapshot.resource_tension);
    hasher.write_opt_str(snapshot.pressure.map(PressureLevel::as_str));
    match snapshot.memory_available_bytes {
        Some(bytes) => {
            hasher.write_bool(true);
            if bytes < 64 * 1024 * 1024 {
                hasher.write_u8(0);
                hasher.write_u64(bytes / (64 * 1024));
            } else {
                hasher.write_u8(1);
                hasher.write_u64(bytes / (64 * 1024 * 1024));
            }
        }
        None => hasher.write_bool(false),
    }
    hasher.write_opt_u64(
        snapshot
            .storage_used_bytes
            .zip(snapshot.storage_total_bytes)
            .filter(|(_, total)| *total > 0)
            .map(|(used, total)| ((used.saturating_mul(100) / total) / 5).min(20)),
    );
    hasher.write_opt_bool(snapshot.network_online);
    hasher.write_opt_bool(snapshot.active_agent_tasks.map(|n| n > 0));
    hasher.write_opt_bool(snapshot.inbound_depth.map(|n| n > 0));
    hasher.write_opt_bool(snapshot.outbound_depth.map(|n| n > 0));
    hasher.write_opt_bool(snapshot.audio_recording);
    hasher.write_opt_bool(snapshot.audio_playing);
    hasher.write_str(&snapshot.source_channel);
    hasher.write_usize(snapshot.open_tasks);
    hasher.write_usize(snapshot.in_progress_tasks);
    hasher.write_usize(snapshot.due_tasks);
    hasher.write_usize(snapshot.high_priority_tasks);
    hasher.write_usize(snapshot.upcoming_reminders);
    hasher.write_u64(snapshot.next_reminder_at);
    match snapshot.system_event_watermark {
        Some(watermark) => {
            hasher.write_bool(true);
            hasher.write_u64(watermark.observed_at);
            hasher.write_u64(watermark.source_set());
        }
        None => hasher.write_bool(false),
    }
    // This fingerprint persists with WorldSense. A VisualView is an ephemeral
    // delivery reference, not proof of retention rights. Do not hash input
    // handles, media digests, presentation counters or per-frame changes.
    // Do not hash the raw idle counters here. They move every second, which turns every
    // idle tick into an artificial "world changed" signal and wakes background LLM work
    // even when the qualitative world state is unchanged. The derived fields above
    // (`interaction_mode`, `activity_rhythm`, `situational_pull`) already capture the
    // meaningful bucket transitions.
    hasher.finish_u64()
}

pub fn run_world_sense_refresh(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: WorldSenseRefreshContext<'_>,
    input: WorldSenseRefreshInput<'_>,
    snapshot: &WorldSnapshot,
    profile: MemoryProfile,
) -> Result<WorldSenseRefreshOutcome> {
    let subject_id = input.mounted_subject_id;
    let relationship_id =
        relationship_scope_id(input.mounted_subject_id, input.channel, input.chat_id);
    let existing_world_sense = ctx.world_sense_store.get(&relationship_id)?;
    let summary_text = ctx
        .session_summary_store
        .get_with_count(input.chat_id)?
        .map(|(summary, _)| summary);
    let execution_state = ctx.execution_state_store.get(input.chat_id)?;
    let self_continuity = ctx.self_continuity_store.get(subject_id)?;
    let autonomy_strategy = ctx.autonomy_strategy_store.get(subject_id)?;
    run_world_sense_refresh_with_state(
        http,
        llm,
        ctx,
        input,
        profile,
        &relationship_id,
        existing_world_sense,
        snapshot,
        summary_text.as_deref(),
        execution_state.as_ref(),
        self_continuity.as_ref(),
        autonomy_strategy.as_ref(),
        None,
        None,
    )
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_world_sense_refresh_with_state(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: WorldSenseRefreshContext<'_>,
    input: WorldSenseRefreshInput<'_>,
    profile: MemoryProfile,
    relationship_id: &str,
    existing_world_sense: Option<WorldSense>,
    snapshot: &WorldSnapshot,
    summary_text: Option<&str>,
    execution_state: Option<&ExecutionState>,
    self_continuity: Option<&SelfContinuity>,
    autonomy_strategy: Option<&AutonomyStrategy>,
    decision_override: Option<bool>,
    recent_override: Option<&[SessionMessage]>,
) -> Result<WorldSenseRefreshOutcome> {
    // Lease checks and mutations must use the same owner as the loaded snapshot.
    if !decision_override.unwrap_or_else(|| {
        memory_policy(profile)
            .world_sense
            .should_refresh(input, existing_world_sense.is_some())
    }) {
        return Ok(WorldSenseRefreshOutcome::Skipped);
    }

    let policy = memory_policy(profile).world_sense;
    crate::platform::task_wdt::feed_current_task();
    let owned_recent;
    let recent = if let Some(recent) = recent_override {
        recent_window(recent, policy.recent_message_count)
    } else {
        owned_recent = ctx
            .session_store
            .load_recent(input.chat_id, policy.recent_message_count)?;
        recent_window(owned_recent.as_slice(), policy.recent_message_count)
    };
    crate::platform::task_wdt::feed_current_task();
    let prompt = build_world_sense_refresh_input(
        existing_world_sense.as_ref(),
        snapshot,
        summary_text,
        execution_state,
        self_continuity,
        autonomy_strategy,
        recent,
        policy,
    );
    let messages = [Message {
        role: Cow::Borrowed("user"),
        content: prompt,
    }];
    crate::platform::task_wdt::feed_current_task();
    let response = llm.chat(
        http,
        WORLD_SENSE_SYSTEM_PROMPT,
        &messages,
        None,
        ToolChoicePolicy::Auto,
    )?;
    crate::platform::task_wdt::feed_current_task();
    match parse_world_sense_response(response.content.trim(), snapshot, input.now_secs) {
        ParsedWorldSenseResponse::Skip => Ok(WorldSenseRefreshOutcome::Skipped),
        ParsedWorldSenseResponse::Clear => {
            crate::platform::task_wdt::feed_current_task();
            let latest = ctx.world_sense_store.get(relationship_id)?;
            if whole_record_lease_advanced(
                existing_world_sense.as_ref(),
                latest.as_ref(),
                existing_world_sense
                    .as_ref()
                    .map(|value| value.updated_at)
                    .unwrap_or(0),
                latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
            ) {
                Ok(WorldSenseRefreshOutcome::Skipped)
            } else if latest.is_some() {
                crate::platform::task_wdt::feed_current_task();
                ctx.world_sense_store.clear(relationship_id)?;
                Ok(WorldSenseRefreshOutcome::Cleared)
            } else {
                Ok(WorldSenseRefreshOutcome::Skipped)
            }
        }
        ParsedWorldSenseResponse::Update(next) => {
            crate::platform::task_wdt::feed_current_task();
            let latest = ctx.world_sense_store.get(relationship_id)?;
            let lease_advanced = whole_record_lease_advanced(
                existing_world_sense.as_ref(),
                latest.as_ref(),
                existing_world_sense
                    .as_ref()
                    .map(|value| value.updated_at)
                    .unwrap_or(0),
                latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
            );
            if latest.as_ref() == Some(&next) || lease_advanced {
                Ok(WorldSenseRefreshOutcome::Skipped)
            } else {
                crate::platform::task_wdt::feed_current_task();
                ctx.world_sense_store.set(relationship_id, &next)?;
                Ok(WorldSenseRefreshOutcome::Updated)
            }
        }
    }
}

enum ParsedWorldSenseResponse {
    Skip,
    Clear,
    Update(WorldSense),
}

fn parse_world_sense_response(
    raw: &str,
    snapshot: &WorldSnapshot,
    now_secs: u64,
) -> ParsedWorldSenseResponse {
    match parse_llm_json_payload(raw) {
        LlmJsonPayload::Null => ParsedWorldSenseResponse::Clear,
        LlmJsonPayload::Absent => ParsedWorldSenseResponse::Skip,
        LlmJsonPayload::Value(value) => {
            let Some(object) = value.as_object() else {
                return ParsedWorldSenseResponse::Skip;
            };
            let Some(next) = normalize_world_sense(
                WorldSense {
                    current_scene: get_object_text(object, "current_scene"),
                    body_state: get_object_text(object, "body_state"),
                    social_field: get_object_text(object, "social_field"),
                    world_changes: get_object_text(object, "world_changes"),
                    external_focus: get_object_text(object, "external_focus"),
                    source_fingerprint: world_snapshot_fingerprint(snapshot),
                    updated_at: now_secs,
                },
                now_secs,
            ) else {
                return ParsedWorldSenseResponse::Skip;
            };
            ParsedWorldSenseResponse::Update(next)
        }
    }
}

fn recent_window(recent: &[SessionMessage], limit: usize) -> &[SessionMessage] {
    let start = recent.len().saturating_sub(limit);
    &recent[start..]
}

fn normalize_world_sense(mut world_sense: WorldSense, now_secs: u64) -> Option<WorldSense> {
    world_sense.current_scene = truncate_content_to_max(
        world_sense.current_scene.trim(),
        WORLD_SENSE_FIELD_MAX_CHARS,
    )
    .trim()
    .to_string();
    world_sense.body_state =
        truncate_content_to_max(world_sense.body_state.trim(), WORLD_SENSE_FIELD_MAX_CHARS)
            .trim()
            .to_string();
    world_sense.social_field =
        truncate_content_to_max(world_sense.social_field.trim(), WORLD_SENSE_FIELD_MAX_CHARS)
            .trim()
            .to_string();
    world_sense.world_changes = truncate_content_to_max(
        world_sense.world_changes.trim(),
        WORLD_SENSE_FIELD_MAX_CHARS,
    )
    .trim()
    .to_string();
    world_sense.external_focus = truncate_content_to_max(
        world_sense.external_focus.trim(),
        WORLD_SENSE_FIELD_MAX_CHARS,
    )
    .trim()
    .to_string();
    world_sense.updated_at = now_secs;
    world_sense.is_meaningful().then_some(world_sense)
}

fn normalize_channel(channel: &str) -> &str {
    let channel = channel.trim();
    if channel.is_empty() || channel.starts_with('_') || channel == "cron" {
        ""
    } else {
        channel
    }
}

fn describe_day_phase(hour: u32) -> &'static str {
    match hour {
        5..=10 => "morning",
        11..=16 => "daytime",
        17..=21 => "evening",
        _ => "night",
    }
}

fn observed_age(now: u64, at: u64) -> Option<u64> {
    now.checked_sub(at).filter(|_| at != 0)
}

fn describe_interaction_mode(
    source_channel: &str,
    user_idle_secs: Option<u64>,
    autonomy_idle_secs: Option<u64>,
) -> &'static str {
    if source_channel.is_empty() {
        if autonomy_idle_secs.is_some_and(|secs| secs <= 10 * 60) {
            "self_maintenance"
        } else {
            "background_idle"
        }
    } else {
        match user_idle_secs {
            None => "unknown",
            Some(0..=180) if source_channel == "voice" => "recent_voice_exchange",
            Some(0..=180) => "live_exchange",
            Some(181..=1800) => "paused_exchange",
            Some(_) => "stale_thread_watch",
        }
    }
}

fn describe_activity_rhythm(
    conversation_idle_secs: Option<u64>,
    host_user_idle_secs: Option<u64>,
    autonomy_idle_secs: Option<u64>,
    active_agent_tasks: Option<u32>,
    upcoming_reminders: usize,
    due_tasks: usize,
    in_progress_tasks: usize,
) -> &'static str {
    if active_agent_tasks.is_some_and(|n| n > 0) {
        "active_processing"
    } else if due_tasks > 0 || in_progress_tasks > 0 {
        "task_pulled"
    } else if upcoming_reminders > 0 && conversation_idle_secs.is_some_and(|secs| secs <= 30 * 60) {
        "lightly_primed"
    } else if host_user_idle_secs.is_some_and(|s| s > 2 * 60 * 60)
        || conversation_idle_secs.is_some_and(|secs| secs > 2 * 60 * 60)
    {
        "long_idle"
    } else if autonomy_idle_secs.is_some_and(|secs| secs > 2 * 60 * 60) {
        "autonomy_dormant"
    } else {
        "steady"
    }
}

fn describe_situational_pull(
    source_channel: &str,
    conversation_idle_secs: Option<u64>,
    due_tasks: usize,
    high_priority_tasks: usize,
    next_reminder_at: u64,
    now_secs: u64,
) -> &'static str {
    if due_tasks > 0
        || (next_reminder_at > 0 && next_reminder_at.saturating_sub(now_secs) <= 15 * 60)
    {
        "time_sensitive"
    } else if high_priority_tasks > 0 {
        "task_followthrough"
    } else if source_channel.is_empty() {
        "self_maintenance_window"
    } else {
        match conversation_idle_secs {
            None => "unknown",
            Some(0..=300) => "reply_ready",
            Some(301..=3600) => "light_watch",
            Some(_) => "self_maintenance_window",
        }
    }
}

fn describe_resource_tension(
    pressure: Option<PressureLevel>,
    memory_available_bytes: Option<u64>,
    storage_used_bytes: Option<u64>,
    storage_total_bytes: Option<u64>,
    inbound_depth: Option<u32>,
    outbound_depth: Option<u32>,
) -> &'static str {
    let storage_ratio = match (storage_used_bytes, storage_total_bytes) {
        (Some(used), Some(total)) if total > 0 => Some(used.saturating_mul(100) / total),
        _ => None,
    };
    if pressure.is_none()
        && memory_available_bytes.is_none()
        && storage_ratio.is_none()
        && inbound_depth.is_none()
        && outbound_depth.is_none()
    {
        return "";
    }
    if pressure.is_some_and(|p| p != PressureLevel::Normal)
        || memory_available_bytes.is_some_and(|m| m < 128 * 1024)
        || storage_ratio.is_some_and(|r| r >= 90)
        || inbound_depth.is_some_and(|d| d >= 3)
        || outbound_depth.is_some_and(|d| d >= 3)
    {
        "tight"
    } else if memory_available_bytes.is_some_and(|m| m < 512 * 1024)
        || storage_ratio.is_some_and(|r| r >= 75)
        || inbound_depth.is_some_and(|d| d > 0)
        || outbound_depth.is_some_and(|d| d > 0)
    {
        "guarded"
    } else {
        "light"
    }
}

#[allow(clippy::too_many_arguments)]
fn build_world_sense_refresh_input(
    existing_world_sense: Option<&WorldSense>,
    snapshot: &WorldSnapshot,
    summary_text: Option<&str>,
    execution_state: Option<&ExecutionState>,
    self_continuity: Option<&SelfContinuity>,
    autonomy_strategy: Option<&AutonomyStrategy>,
    recent: &[SessionMessage],
    policy: WorldSensePolicy,
) -> String {
    let mut input = String::with_capacity(4096);
    if let Some(block) = render_world_snapshot_block(snapshot, policy.snapshot_max_len) {
        input.push_str(block.trim());
        input.push_str("\n\n");
    }
    input.push_str("## Snapshot Reading Guide\n");
    input.push_str("- current_scene describes the observed interaction situation using interaction_mode, activity_rhythm, and situational_pull. It does not imply an outdoor location or a room. Never invent physical surroundings.\n");
    input.push_str("- User-local runtime time with its offset/time zone is the only current clock. Do not turn UTC epochs, remembered scenes or time-of-day impressions into a competing clock. If user-local time is absent, omit current-time claims entirely.\n");
    input.push_str("- body_state should translate device/body/resource_tension into a lived operational condition.\n");
    input.push_str("- social_field should capture how open, paused, direct, or distant the interaction field feels right now.\n");
    input.push_str("- world_changes should name what recently shifted in the outside situation, not your inward state.\n");
    input.push_str(
        "- external_focus should say what in the external world deserves attention next.\n\n",
    );
    if let Some(summary_text) = summary_text.filter(|text| !text.trim().is_empty()) {
        let summary = truncate_content_to_max(summary_text.trim(), policy.grounding_max_len);
        let _ = writeln!(input, "Summary: {}", scrub_credentials(summary.as_ref()));
    }
    if let Some(block) = execution_state.and_then(|state| {
        render_execution_state_block(
            state,
            policy.grounding_max_len.min(
                memory_policy(MemoryProfile::Standard)
                    .execution_state
                    .render_max_len,
            ),
        )
    }) {
        let _ = writeln!(input, "\n{}\n", block);
    }
    if let Some(block) = self_continuity
        .and_then(|continuity| render_self_continuity_block(continuity, policy.grounding_max_len))
    {
        let _ = writeln!(input, "\n{}\n", block);
    }
    if let Some(block) = autonomy_strategy
        .and_then(|strategy| render_autonomy_strategy_block(strategy, policy.grounding_max_len))
    {
        let _ = writeln!(input, "\n{}\n", block);
    }
    if let Some(block) = existing_world_sense.and_then(|world_sense| {
        render_world_sense_block(world_sense, policy.existing_world_sense_max_len)
    }) {
        let _ = writeln!(input, "\nExisting world sense:\n{}\n", block);
    } else {
        let _ = writeln!(input, "\nExisting world sense: empty\n");
    }
    input.push_str("Recent transcript:\n");
    for message in recent {
        let preview = truncate_content_to_max(&message.content, policy.transcript_preview_chars);
        let _ = writeln!(
            input,
            "- {}: {}",
            message.role,
            scrub_credentials(preview.as_ref())
        );
    }
    input
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    mod event_evidence;
    mod time_evidence;

    #[test]
    fn parse_world_sense_response_coerces_nested_fields() {
        let snapshot = WorldSnapshot {
            now_secs: 42,
            perceptions: Vec::new(),
            user_local_time: None,
            interaction_mode: "live_exchange".to_string(),
            activity_rhythm: "steady".to_string(),
            situational_pull: "reply_ready".to_string(),
            resource_tension: "light".to_string(),
            pressure: Some(PressureLevel::Normal),
            memory_available_bytes: Some(512 * 1024),
            storage_used_bytes: Some(8 * 1024),
            storage_total_bytes: Some(64 * 1024),
            network_online: Some(true),
            host_user_idle_secs: None,
            active_agent_tasks: Some(0),
            inbound_depth: Some(0),
            outbound_depth: Some(0),
            audio_recording: Some(false),
            audio_playing: Some(false),
            source_channel: "qq".to_string(),
            open_tasks: 1,
            in_progress_tasks: 0,
            due_tasks: 0,
            high_priority_tasks: 0,
            upcoming_reminders: 0,
            next_reminder_at: 0,
            conversation_idle_secs: Some(0),
            autonomy_idle_secs: Some(0),
            system_event_watermark: None,
        };
        let raw = json!({
            "current_scene": { "place": "desk", "status": ["quiet", "focused"] },
            "body_state": ["powered", "stable"],
            "social_field": "direct chat",
            "world_changes": 2,
            "external_focus": { "task": "fix parser" }
        })
        .to_string();
        let ParsedWorldSenseResponse::Update(parsed) =
            parse_world_sense_response(&raw, &snapshot, 42)
        else {
            panic!("expected parsed world sense");
        };
        assert!(parsed.current_scene.contains("place: desk"));
        assert_eq!(parsed.body_state, "powered; stable");
        assert_eq!(parsed.world_changes, "2");
        assert!(parsed.external_focus.contains("task: fix parser"));
    }

    #[test]
    fn render_world_snapshot_block_includes_outer_state() {
        let block = render_world_snapshot_block(
            &WorldSnapshot {
                now_secs: 42,
                perceptions: Vec::new(),
                user_local_time: None,
                interaction_mode: "live_exchange".to_string(),
                activity_rhythm: "steady".to_string(),
                situational_pull: "reply_ready".to_string(),
                resource_tension: "light".to_string(),
                pressure: Some(PressureLevel::Normal),
                memory_available_bytes: Some(512 * 1024),
                storage_used_bytes: Some(8 * 1024),
                storage_total_bytes: Some(64 * 1024),
                network_online: Some(true),
                host_user_idle_secs: None,
                active_agent_tasks: Some(0),
                inbound_depth: Some(0),
                outbound_depth: Some(0),
                audio_recording: Some(false),
                audio_playing: Some(false),
                source_channel: "chat_channel".to_string(),
                open_tasks: 2,
                in_progress_tasks: 1,
                due_tasks: 1,
                high_priority_tasks: 1,
                upcoming_reminders: 2,
                next_reminder_at: 123,
                conversation_idle_secs: Some(45),
                autonomy_idle_secs: Some(90),
                system_event_watermark: None,
            },
            1024,
        )
        .expect("snapshot block");
        assert!(block.contains("## World Snapshot"));
        assert!(block.contains("chat_channel"));
        assert!(block.contains("Task/reminder field:"));
        assert!(block.contains("interaction_mode=live_exchange"));
    }

    #[test]
    fn render_world_sense_block_includes_focus() {
        let block = render_world_sense_block(
            &WorldSense {
                current_scene: "Quiet evening after a recent user exchange.".to_string(),
                body_state: "Network is stable and system pressure is low.".to_string(),
                social_field: "The user is present but not rapid-fire.".to_string(),
                world_changes: "The outside world is settling back into idle.".to_string(),
                external_focus: "Keep light watch on near-term reminders.".to_string(),
                source_fingerprint: 1,
                updated_at: 2,
            },
            1024,
        )
        .expect("world sense block");
        assert!(block.contains("## World Sense"));
        assert!(block.contains("External focus"));
    }

    fn sample_snapshot() -> WorldSnapshot {
        WorldSnapshot {
            now_secs: 42,
            perceptions: Vec::new(),
            user_local_time: None,
            interaction_mode: "paused_exchange".to_string(),
            activity_rhythm: "steady".to_string(),
            situational_pull: "light_watch".to_string(),
            resource_tension: "light".to_string(),
            pressure: Some(PressureLevel::Normal),
            memory_available_bytes: Some(512 * 1024),
            storage_used_bytes: Some(8 * 1024),
            storage_total_bytes: Some(64 * 1024),
            network_online: Some(true),
            host_user_idle_secs: None,
            active_agent_tasks: Some(0),
            inbound_depth: Some(0),
            outbound_depth: Some(0),
            audio_recording: Some(false),
            audio_playing: Some(false),
            source_channel: "chat_channel".to_string(),
            open_tasks: 0,
            in_progress_tasks: 0,
            due_tasks: 0,
            high_priority_tasks: 0,
            upcoming_reminders: 0,
            next_reminder_at: 0,
            conversation_idle_secs: Some(600),
            autonomy_idle_secs: Some(120),
            system_event_watermark: None,
        }
    }

    #[test]
    fn world_snapshot_fingerprint_ignores_raw_idle_counter_drift() {
        let first = sample_snapshot();
        let mut second = first.clone();
        second.conversation_idle_secs = Some(660);
        second.autonomy_idle_secs = Some(180);
        second.host_user_idle_secs = Some(1800);

        assert_eq!(
            world_snapshot_fingerprint(&first),
            world_snapshot_fingerprint(&second)
        );

        second.activity_rhythm = "autonomy_dormant".to_string();
        assert_ne!(
            world_snapshot_fingerprint(&first),
            world_snapshot_fingerprint(&second)
        );
    }

    #[derive(Default)]
    struct EmptyRemindAtStore;
    impl RemindAtStore for EmptyRemindAtStore {
        fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<ReminderItem>> {
            Ok(None)
        }
        fn upsert(&self, _reminder: &ReminderItem) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
            Ok(false)
        }
        fn list_due(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<ReminderItem>> {
            Ok(Vec::new())
        }
        fn delete_due(&self, _reminder: &ReminderItem) -> Result<bool> {
            Ok(false)
        }
        fn list_upcoming(
            &self,
            _channel: &str,
            _chat_id: &str,
            _now_unix_secs: u64,
            _limit: usize,
        ) -> Result<Vec<ReminderItem>> {
            Ok(Vec::new())
        }
    }

    #[derive(Default)]
    struct EmptyTaskStore;
    impl TaskStore for EmptyTaskStore {
        fn list(
            &self,
            _channel: &str,
            _chat_id: &str,
            _query: TaskQuery,
        ) -> Result<Vec<crate::task::TaskItem>> {
            Ok(Vec::new())
        }
        fn get(
            &self,
            _channel: &str,
            _chat_id: &str,
            _id: &str,
        ) -> Result<Option<crate::task::TaskItem>> {
            Ok(None)
        }
        fn upsert(&self, _task: &crate::task::TaskItem) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
            Ok(false)
        }
        fn list_due_unnotified(
            &self,
            _now_unix_secs: u64,
            _limit: usize,
        ) -> Result<Vec<crate::task::TaskItem>> {
            Ok(Vec::new())
        }
        fn mark_due_notified(
            &self,
            _task: &crate::task::TaskItem,
            _notified_at_unix_secs: u64,
        ) -> Result<bool> {
            Ok(false)
        }
    }

    #[test]
    fn world_snapshot_omits_unavailable_telemetry_and_buckets_memory() {
        let ctx = WorldSnapshotContext {
            chat_id: "c1",
            source_channel: "desktop",
            now_secs: 10_000,
            user_local_time: None,
            self_continuity: None,
            perceptions: &[],
            resource_snapshot: None,
            host_environment: None,
            system_event_watermark: None,
            remind_store: &EmptyRemindAtStore,
            task_store: &EmptyTaskStore,
        };
        let empty = build_world_snapshot_from_commitments(ctx, &[], &[]).unwrap();
        assert!(empty.resource_tension.is_empty());
        assert_eq!(empty.pressure, None);
        assert_eq!(empty.network_online, None);
        let rendered = render_world_snapshot_block(&empty, 2048).unwrap();
        assert!(!rendered.contains("Device/body:"));
        assert!(!rendered.contains("Runtime load:"));
        assert!(!rendered.contains("wifi_connected"));
        assert!(!rendered.contains("mem_available_kb"));
        assert!(!rendered.contains("resource_tension"));
        assert!(render_world_snapshot_context_without_clock(&empty, 1024)
            .is_none_or(|fg| !fg.contains("operating resources")));

        let mut mem_a = sample_snapshot();
        mem_a.memory_available_bytes = Some(128 * 1024 * 1024 + 1024);
        let mut mem_b = mem_a.clone();
        mem_b.memory_available_bytes = Some(128 * 1024 * 1024 + 512 * 1024);
        assert_eq!(
            world_snapshot_fingerprint(&mem_a),
            world_snapshot_fingerprint(&mem_b)
        );
        mem_b.memory_available_bytes = Some(256 * 1024 * 1024);
        assert_ne!(
            world_snapshot_fingerprint(&mem_a),
            world_snapshot_fingerprint(&mem_b)
        );
        let mut net = mem_a.clone();
        net.network_online = Some(false);
        assert_ne!(
            world_snapshot_fingerprint(&mem_a),
            world_snapshot_fingerprint(&net)
        );

        let mut host_a = build_world_snapshot_from_commitments(
            WorldSnapshotContext {
                host_environment: Some(&HostEnvironmentSnapshot {
                    host_user_idle_secs: Some(600),
                    ..HostEnvironmentSnapshot::default()
                }),
                ..ctx
            },
            &[],
            &[],
        )
        .unwrap();
        let host_b = build_world_snapshot_from_commitments(
            WorldSnapshotContext {
                host_environment: Some(&HostEnvironmentSnapshot {
                    host_user_idle_secs: Some(650),
                    ..HostEnvironmentSnapshot::default()
                }),
                ..ctx
            },
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(
            world_snapshot_fingerprint(&host_a),
            world_snapshot_fingerprint(&host_b)
        );
        let host_long = build_world_snapshot_from_commitments(
            WorldSnapshotContext {
                host_environment: Some(&HostEnvironmentSnapshot {
                    host_user_idle_secs: Some(3 * 60 * 60),
                    ..HostEnvironmentSnapshot::default()
                }),
                ..ctx
            },
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(host_long.activity_rhythm, "long_idle");
        assert_ne!(
            world_snapshot_fingerprint(&host_a),
            world_snapshot_fingerprint(&host_long)
        );
        host_a.host_user_idle_secs = Some(600);
        assert!(render_world_snapshot_block(&host_a, 2048)
            .unwrap()
            .contains("host_user_idle_secs=600"));
    }
    #[test]
    fn local_clock_rendering_and_fingerprint_preserve_zone_and_calendar_identity() {
        let first = sample_snapshot();
        // Local date and zone are part of the observation identity; minute
        // drift is not a reason to regenerate the learned situational summary.
        let at = crate::util::ymdhms_to_epoch(2026, 10, 29, 6, 14, 0);
        let mut local = first.clone();
        local.now_secs = at;
        local.user_local_time =
            Some(UserLocalTimeContext::new(at, 28_800, "Asia/Shanghai").unwrap());
        let mut minute_later = local.clone();
        minute_later.now_secs += 60;
        minute_later.user_local_time =
            Some(UserLocalTimeContext::new(at + 60, 28_800, "Asia/Shanghai").unwrap());
        assert_eq!(
            world_snapshot_fingerprint(&local),
            world_snapshot_fingerprint(&minute_later)
        );
        for (epoch, offset, zone) in [
            (at, 0, "UTC"),
            (at, 28_800, "Asia/Singapore"),
            (at + 86_400, 28_800, "Asia/Shanghai"),
        ] {
            let mut changed = local.clone();
            changed.now_secs = epoch;
            changed.user_local_time = Some(UserLocalTimeContext::new(epoch, offset, zone).unwrap());
            assert_ne!(
                world_snapshot_fingerprint(&local),
                world_snapshot_fingerprint(&changed)
            );
        }

        let text = render_world_snapshot_block(&local, 2048).unwrap();
        assert!(text.contains("2026-10-29 14:14:00 UTC+08:00 [Asia/Shanghai]"));
        assert!(!text.contains("06:14"));
        assert!(!text.contains("Outer scene now"));
        for budget in 1..=200 {
            let short = render_world_snapshot_block(&local, budget).unwrap();
            assert!(short.chars().count() <= budget);
            if short.contains("14:14") {
                assert!(short.contains("UTC+08:00 [Asia/Shanghai]"));
            }
        }
        for budget in [1, 64, 200, 2048] {
            let foreground = render_world_snapshot_context_without_clock(&local, budget);
            assert!(foreground
                .as_ref()
                .is_none_or(|text| text.chars().count() <= budget));
            if budget == 2048 {
                assert!(foreground.is_some());
            }
            let Some(foreground) = foreground else {
                continue;
            };
            assert!(!foreground.contains("User-local time"));
            assert!(!foreground.contains("14:14"));
            assert!(!foreground.contains("UTC+08:00"));
            assert!(!foreground.contains("Local day phase"));
            assert!(!foreground.contains("mem_available_kb"));
            assert!(!foreground.contains("Device/body"));
            assert!(!foreground.contains("pressure="));
            assert!(!foreground.contains("active_http"));
        }
        let unknown = render_world_snapshot_block(&first, 2048).unwrap();
        assert!(!unknown.contains("User-local time"));
        assert!(!unknown.contains("time zone:"));
        assert!(!unknown.contains("Local day phase:"));
        assert!(!unknown.contains("00:00"));
        assert!(!unknown.contains("next_reminder_in_secs"));
        assert!(!unknown.contains("unavailable"));
        assert!(!unknown.contains("unknown"));
        local.next_reminder_at = at + 120;
        let reminder = render_world_snapshot_block(&local, 2048).unwrap();
        assert!(reminder.contains("next_reminder_in_secs=120"));
        assert!(!reminder.contains(&(at + 120).to_string()));
    }
}
