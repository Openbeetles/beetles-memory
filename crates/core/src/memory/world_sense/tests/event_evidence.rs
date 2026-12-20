use super::*;
use crate::memory::{
    ContinuityPulseKind, EpisodicContinuityPulseV1, PerceptionSourceKey, PerceptionSourceKind,
    SubjectWorkingContinuityV1, VisualInputKind, VisualView,
};

fn event(chat: &str, seq: u64) -> EpisodicContinuityPulseV1 {
    EpisodicContinuityPulseV1 {
        pulse_id: format!("ep:6:daemon:{}:{chat}:t{seq}", chat.len()),
        kind: ContinuityPulseKind::SystemEvent,
        source_channel_id: "daemon".into(),
        source_conversation_id: chat.into(),
        source_turn_id: format!("t{seq}"),
        source_sequence: seq,
        actor_speaker_id: None,
        relationship_id: None,
        observed_at: 42,
        situation_gist: "PRIVATE_EVENT".into(),
        outcome_or_commitment: "PRIVATE_OUTCOME".into(),
    }
}

fn snapshot_for(swc: &SubjectWorkingContinuityV1) -> WorldSnapshot {
    let mut world = sample_snapshot();
    world.now_secs = 100;
    world.system_event_watermark = swc.latest_system_event_watermark(world.now_secs);
    world
}

fn fingerprint(swc: &SubjectWorkingContinuityV1) -> u64 {
    world_snapshot_fingerprint(&snapshot_for(swc))
}

#[test]
fn independent_events_in_one_second_change_the_world_even_below_the_max_sequence() {
    let mut swc = SubjectWorkingContinuityV1::new("space", "subject");
    swc.record_pulse(event("one", 9), 2, 6);
    let initial = fingerprint(&swc);
    swc.record_pulse(event("one", 8), 2, 6);
    assert_ne!(initial, fingerprint(&swc));
}

#[test]
fn conversation_local_sequences_do_not_alias() {
    let mut swc = SubjectWorkingContinuityV1::new("space", "subject");
    swc.record_pulse(event("one", 1), 2, 6);
    let initial = fingerprint(&swc);
    swc.record_pulse(event("two", 1), 2, 6);
    assert_ne!(initial, fingerprint(&swc));
}

#[test]
fn retry_preserves_the_original_observation_time_and_order() {
    let mut swc = SubjectWorkingContinuityV1::new("space", "subject");
    swc.record_pulse(event("one", 1), 2, 6);
    swc.record_pulse(event("two", 2), 2, 6);
    let original = swc.clone();
    let mut retry = event("one", 1);
    retry.observed_at = 99;
    swc.record_pulse(retry, 2, 6);
    assert_eq!(fingerprint(&original), fingerprint(&swc));
    assert_eq!(original, swc);
}

#[test]
fn order_text_and_user_turns_do_not_contribute_to_the_event_fingerprint() {
    let mut swc = SubjectWorkingContinuityV1::new("space", "subject");
    swc.record_pulse(event("PRIVATE_CHAT", 1), 2, 6);
    swc.record_pulse(event("two", 2), 2, 6);
    let original = fingerprint(&swc);
    swc.pulses.reverse();
    swc.pulses[0].situation_gist.clear();
    swc.pulses[0].outcome_or_commitment.clear();
    let mut user = event("private-user", 3);
    user.observed_at = 98;
    user.kind = ContinuityPulseKind::UserExchange;
    user.actor_speaker_id = Some("owner".into());
    swc.record_pulse(user, 2, 6);
    assert_eq!(original, fingerprint(&swc));
    let rendered = render_world_snapshot_block(&snapshot_for(&swc), 4096).unwrap();
    assert!(rendered.contains("latest_system_event_age_secs=58"));
    assert!(!rendered.contains("PRIVATE_"));
}

#[test]
fn a_visual_view_without_retention_authority_is_not_a_durable_change_signal() {
    let mut snapshot = sample_snapshot();
    let without_view = world_snapshot_fingerprint(&snapshot);
    for source_kind in [
        PerceptionSourceKind::HumanUserSharedMedia,
        PerceptionSourceKind::HostVisualObservation,
    ] {
        let view = PerceptionView::Visual(VisualView {
            input_id: "image-1".into(),
            source_key: PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host".into(),
                device_id: None,
                source_id: "source".into(),
                source_generation: 1,
            },
            source_kind,
            kind: VisualInputKind::Image,
            presented_at_unix_ms: 42_000,
            media_sha256: vec![format!("sha256:{}", "a".repeat(64))],
            revoke_epoch: 1,
        });
        view.validate_contract().unwrap();
        snapshot.perceptions = vec![view];
        assert_eq!(without_view, world_snapshot_fingerprint(&snapshot));
    }
}

#[test]
fn watermark_binds_the_source_domain_and_sequence_but_ignores_invalid_times() {
    let mut swc = SubjectWorkingContinuityV1::new("space", "subject");
    let empty = fingerprint(&swc);
    for observed_at in [0, 101] {
        let mut invalid = event("one", 1);
        invalid.observed_at = observed_at;
        swc.record_pulse(invalid, 2, 6);
        assert_eq!(empty, fingerprint(&swc));
        swc.pulses.clear();
    }
    swc.record_pulse(event("one", 2), 2, 6);
    let known = fingerprint(&swc);
    assert_ne!(empty, known);
    let mut other = swc.clone();
    other.pulses[0].source_sequence += 1;
    assert_ne!(known, fingerprint(&other));
    let mut other = swc.clone();
    other.pulses[0].source_channel_id = "other".into();
    assert_ne!(known, fingerprint(&other));
    let mut other = swc.clone();
    other.mounted_subject_id = "other".into();
    assert_ne!(known, fingerprint(&other));
    let mut other = swc.clone();
    other.memory_space_id = "other".into();
    assert_ne!(known, fingerprint(&other));
    swc.record_pulse(event("two", 2), 2, 6);
    assert!(swc.withdraw_turns(&[("daemon", "two", "t2")], 80));
    assert_eq!(known, fingerprint(&swc));
}
