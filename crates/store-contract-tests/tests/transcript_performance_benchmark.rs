#![cfg(feature = "sqlite-store")]
mod support;

use std::time::{Duration, Instant};

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    CanonicalTurnDelta, ConversationKey, ConversationScope, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, TranscriptInputMessage, TranscriptTurnRecord,
};
use bm_core::platform::Platform;
use bm_sdk::nonproduction_replay_harness::{StoreBackendConfig, StoreCapacityBudget};
use serde_json::json;

fn percentile_micros(samples: &[Duration], percentile: usize) -> u128 {
    let mut micros = samples.iter().map(Duration::as_micros).collect::<Vec<_>>();
    micros.sort_unstable();
    let index = micros.len().saturating_mul(percentile).saturating_add(99) / 100;
    micros[index.saturating_sub(1).min(micros.len().saturating_sub(1))]
}

fn benchmark_turn(key: &ConversationKey, sequence: usize) -> TranscriptTurnRecord {
    let turn_id = format!("turn-{sequence:04}");
    let delta = CanonicalTurnDelta {
        turn_id,
        conversation: ConversationScope {
            channel: key.channel_id.clone(),
            chat_id: "benchmark-chat".to_string(),
            conversation_id: Some(key.conversation_id.clone()),
        },
        subject: "benchmark-subject".to_string(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: bm_core::memory::IngressKind::User,
            channel: key.channel_id.clone(),
            provider: Some("fixed-benchmark-provider".to_string()),
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: Some(format!("request-{sequence:04}")),
            client_conversation_hint: Some("benchmark-chat".to_string()),
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(format!(
            "fixed benchmark input {sequence}"
        ))],
        assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("fixed benchmark response"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    TranscriptTurnRecord::from_delta(key, 0, &delta, Vec::new(), 1_800_000_000)
        .expect("benchmark turn")
}

#[test]
#[ignore = "manual fixed-fixture release benchmark; run with --release --ignored --nocapture"]
fn sqlite_transcript_append_and_tail_benchmark() {
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-transcript-benchmark-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let config = StoreBackendConfig::sqlite(
        root.join("memory.sqlite3"),
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("SQLite benchmark config")
    .try_with_nonproduction_store_budget_limit(StoreCapacityBudget::full().into_runtime_budget())
    .expect("full benchmark budget");
    let platform = support::open_store(config).expect("open SQLite benchmark store");
    let store = platform.conversation_transcript_store();
    let key =
        ConversationKey::new("benchmark-space", "llm.gateway", "benchmark-conversation").unwrap();
    let mut append_samples = Vec::with_capacity(1_000);

    for sequence in 1..=1_000 {
        let started = Instant::now();
        let report = store
            .append_turn(&benchmark_turn(&key, sequence))
            .expect("append benchmark turn");
        append_samples.push(started.elapsed());
        assert_eq!(report.sequence, sequence as u64);

        if matches!(sequence, 10 | 100 | 1_000) {
            let segment_start = match sequence {
                10 => 0,
                100 => 10,
                1_000 => 100,
                _ => unreachable!(),
            };
            let segment = &append_samples[segment_start..sequence];
            let mut tail_samples = Vec::with_capacity(25);
            for _ in 0..25 {
                let tail_started = Instant::now();
                let tail = store
                    .list_turns(&key, "benchmark-subject", 10)
                    .expect("read benchmark tail");
                tail_samples.push(tail_started.elapsed());
                assert_eq!(tail.len(), 10);
            }
            println!(
                "{}",
                json!({
                    "schema": "beetle-memory.transcript-performance.v1",
                    "backend": "sqlite",
                    "build_profile": if cfg!(debug_assertions) { "debug" } else { "release" },
                    "turn_count": sequence,
                    "append_segment_start": segment_start + 1,
                    "append_samples": segment.len(),
                    "append_micros": {
                        "p50": percentile_micros(segment, 50),
                        "p95": percentile_micros(segment, 95),
                        "max": percentile_micros(segment, 100)
                    },
                    "tail_limit": 10,
                    "tail_samples": tail_samples.len(),
                    "tail_micros": {
                        "p50": percentile_micros(&tail_samples, 50),
                        "p95": percentile_micros(&tail_samples, 95),
                        "max": percentile_micros(&tail_samples, 100)
                    },
                    "main_database_bytes": std::fs::metadata(root.join("memory.sqlite3"))
                        .expect("SQLite main database length").len()
                })
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}
