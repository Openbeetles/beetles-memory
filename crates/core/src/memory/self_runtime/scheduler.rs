use super::*;

pub(super) fn self_runtime_post_reply_no_trigger_reason(
    continuity: Option<&crate::memory::SelfContinuity>,
    strategy: Option<&crate::memory::AutonomyStrategy>,
    has_self_authored_core: bool,
    source_channel: &str,
    tool_calls: u32,
    external_content_used: bool,
    now_secs: u64,
    profile: MemoryProfile,
) -> Option<&'static str> {
    if tool_calls > 0 || external_content_used {
        return None;
    }
    if !has_self_authored_core || strategy.is_none() {
        return None;
    }
    let current_channel = source_channel.trim();
    let previous_channel = continuity
        .map(|state| state.last_user_channel.trim())
        .unwrap_or_default();
    if !current_channel.is_empty()
        && !previous_channel.is_empty()
        && current_channel != previous_channel
    {
        return None;
    }
    let Some(idle_interval_secs) = autonomy_idle_interval_secs(strategy, profile) else {
        return Some("post_reply_autonomy_disabled");
    };
    let last_autonomy_run_at = continuity
        .map(|state| state.last_autonomy_run_at)
        .unwrap_or(0);
    if last_autonomy_run_at == 0
        || now_secs.saturating_sub(last_autonomy_run_at) >= idle_interval_secs
    {
        return None;
    }
    Some("post_reply_runtime_recently_ran")
}

#[cfg(test)]
pub(super) fn should_enqueue_self_runtime_post_reply_with_state(
    continuity: Option<&crate::memory::SelfContinuity>,
    strategy: Option<&crate::memory::AutonomyStrategy>,
    has_self_authored_core: bool,
    source_channel: &str,
    tool_calls: u32,
    external_content_used: bool,
    now_secs: u64,
    profile: MemoryProfile,
) -> bool {
    self_runtime_post_reply_no_trigger_reason(
        continuity,
        strategy,
        has_self_authored_core,
        source_channel,
        tool_calls,
        external_content_used,
        now_secs,
        profile,
    )
    .is_none()
}

#[cfg(test)]
pub(super) fn idle_self_runtime_due(
    now_secs: u64,
    uptime_secs: u64,
    last_user_turn_at: u64,
    last_autonomy_run_at: u64,
    idle_interval_secs: u64,
) -> bool {
    if last_autonomy_run_at > 0 {
        return now_secs.saturating_sub(last_autonomy_run_at) >= idle_interval_secs;
    }

    // First idle runtime after boot should still respect the strategy cadence instead of
    // firing immediately on the first 60s cron tick.
    if last_user_turn_at > 0 && now_secs.saturating_sub(last_user_turn_at) < idle_interval_secs {
        return false;
    }

    uptime_secs >= idle_interval_secs
}

pub fn idle_resource_pressure_blocks_run(
    resource_snapshot: Option<&crate::resource::RuntimeResourceSnapshot>,
    host_environment: Option<&crate::memory::HostEnvironmentSnapshot>,
) -> bool {
    let pressure_critical = resource_snapshot.is_some_and(|snap| {
        snap.source != crate::resource::RuntimeResourceProbeSource::Unavailable
            && !snap.stale
            && snap.pressure == PressureLevel::Critical
    });
    let host_busy = host_environment.is_some_and(|env| {
        env.host_active_tasks.is_some_and(|n| n > 0)
            || env.inbound_depth.is_some_and(|n| n > 0)
            || env.outbound_depth.is_some_and(|n| n > 0)
    });
    pressure_critical || host_busy
}

pub(super) fn idle_memory_hygiene_budget_allows_run(
    resource_snapshot: Option<&crate::resource::RuntimeResourceSnapshot>,
    host_environment: Option<&crate::memory::HostEnvironmentSnapshot>,
) -> bool {
    !idle_resource_pressure_blocks_run(resource_snapshot, host_environment)
}
