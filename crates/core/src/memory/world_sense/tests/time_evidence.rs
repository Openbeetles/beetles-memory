use super::*;

const NOW: u64 = 20_000;
const HOST_IDLE: u64 = 10_800;

fn snapshot(channel: &str, continuity: Option<&SelfContinuity>) -> WorldSnapshot {
    let world = build_world_snapshot(WorldSnapshotContext {
        chat_id: "c1",
        source_channel: channel,
        now_secs: NOW,
        user_local_time: None,
        self_continuity: continuity,
        perceptions: &[],
        resource_snapshot: None,
        host_environment: Some(&HostEnvironmentSnapshot {
            host_user_idle_secs: Some(HOST_IDLE),
            ..Default::default()
        }),
        system_event_watermark: None,
        remind_store: &EmptyRemindAtStore,
        task_store: &EmptyTaskStore,
    })
    .unwrap();
    assert_eq!(world.host_user_idle_secs, Some(HOST_IDLE));
    assert_eq!(world.activity_rhythm, "long_idle");
    world
}

fn observed(channel: &str, at: u64) -> SelfContinuity {
    SelfContinuity {
        last_user_turn_at: at,
        last_user_chat_id: "c1".into(),
        last_user_channel: channel.into(),
        last_autonomy_run_at: at,
        ..Default::default()
    }
}

fn assert_no_time_claim(continuity: Option<&SelfContinuity>) {
    let unknown = snapshot("desktop", continuity);
    let recent = snapshot("desktop", Some(&observed("desktop", NOW - 10)));
    let stale = snapshot("desktop", Some(&observed("desktop", NOW - HOST_IDLE)));
    let foreground = render_world_snapshot_context_without_clock(&unknown, 1024);
    let governance = render_world_snapshot_block(&unknown, 2048).unwrap();
    assert_eq!(unknown.conversation_idle_secs, None);
    assert_eq!(unknown.autonomy_idle_secs, None);
    assert_ne!(
        world_snapshot_fingerprint(&unknown),
        world_snapshot_fingerprint(&recent)
    );
    assert_ne!(
        world_snapshot_fingerprint(&unknown),
        world_snapshot_fingerprint(&stale)
    );
    assert_ne!(unknown.situational_pull, "reply_ready");
    assert!(foreground.is_none_or(|text| !text.contains("conversation")));
    assert!(governance.contains("host_user_idle_secs=10800"));
    for field in ["conversation_idle_secs=", "autonomy_idle_secs="] {
        if let Some((_, suffix)) = governance.split_once(field) {
            assert!(
                !suffix.starts_with(|ch: char| ch.is_ascii_digit()),
                "{field}"
            );
        }
    }
}

#[test]
fn the_route_and_chat_limit_activity_but_not_the_subject_autonomy_clock() {
    let mut other = observed("desktop", NOW - 30);
    other.last_user_chat_id = "other".into();
    for continuity in [other, observed("voice", NOW - 30)] {
        let world = snapshot("desktop", Some(&continuity));
        assert_eq!(world.conversation_idle_secs, None);
        assert_eq!(world.autonomy_idle_secs, Some(30));
        assert_ne!(world.situational_pull, "reply_ready");
    }
    let mut current = observed("desktop", NOW);
    current.last_autonomy_run_at = NOW + 1;
    let world = snapshot("desktop", Some(&current));
    assert_eq!(world.conversation_idle_secs, Some(0));
    assert_eq!(world.autonomy_idle_secs, None);
}

#[test]
fn unavailable_continuity_is_not_a_recent_exchange() {
    assert_no_time_claim(None);
}

#[test]
fn zero_timestamps_do_not_imply_epoch_old_activity() {
    assert_no_time_claim(Some(&SelfContinuity::default()));
}

#[test]
fn future_timestamps_do_not_imply_current_activity() {
    assert_no_time_claim(Some(&observed("desktop", NOW + 1)));
}

#[test]
fn trusted_activity_can_be_current_recent_or_old_despite_host_idle() {
    let current = snapshot("desktop", Some(&observed("desktop", NOW)));
    let recent = snapshot("desktop", Some(&observed("desktop", NOW - 10)));
    let old = snapshot("desktop", Some(&observed("desktop", NOW - HOST_IDLE)));
    assert!(render_world_snapshot_block(&current, 2048)
        .unwrap()
        .contains("conversation_idle_secs=0"));
    assert_eq!(recent.interaction_mode, "live_exchange");
    assert_eq!(recent.situational_pull, "reply_ready");
    assert_eq!(old.interaction_mode, "stale_thread_watch");
    assert_eq!(old.situational_pull, "self_maintenance_window");
    assert_eq!(
        world_snapshot_fingerprint(&current),
        world_snapshot_fingerprint(&recent)
    );
    assert_ne!(
        world_snapshot_fingerprint(&recent),
        world_snapshot_fingerprint(&old)
    );
}

#[test]
fn voice_route_alone_cannot_establish_live_speech() {
    for evidence in [
        None,
        Some(observed("voice", NOW - HOST_IDLE)),
        Some(observed("desktop", NOW - 10)),
        Some(observed("voice", NOW - 10)),
    ] {
        let world = snapshot("voice", evidence.as_ref());
        assert_ne!(world.interaction_mode, "live_voice_exchange");
        let foreground = render_world_snapshot_context_without_clock(&world, 1024);
        assert!(foreground.is_none_or(|text| !text.contains("live voice")));
    }
    let recent = snapshot("voice", Some(&observed("voice", NOW - 10)));
    assert_eq!(recent.interaction_mode, "recent_voice_exchange");
    assert!(render_world_snapshot_context_without_clock(&recent, 1024)
        .unwrap()
        .contains("recent voice activity"));
}
