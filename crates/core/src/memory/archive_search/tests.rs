use super::*;
use crate::error::Result;
use crate::memory::{
    MemoryEvidenceAuthority, SessionMessage, SessionMessageRecord, TranscriptEvidenceRef,
    TurnLedger, TurnLedgerStatus,
};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
struct StubSessionStore {
    chats: Mutex<HashMap<String, Vec<SessionMessage>>>,
    records: Mutex<HashMap<String, Vec<SessionMessageRecord>>>,
}

impl SessionStore for StubSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        unreachable!()
    }

    fn load_recent(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessage>> {
        let guard = self.chats.lock().unwrap_or_else(|e| e.into_inner());
        let items = guard.get(chat_id).cloned().unwrap_or_default();
        let start = items.len().saturating_sub(n);
        Ok(items.into_iter().skip(start).collect())
    }

    fn load_recent_records(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessageRecord>> {
        let guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(items) = guard.get(chat_id).cloned() {
            let start = items.len().saturating_sub(n);
            return Ok(items.into_iter().skip(start).collect());
        }
        drop(guard);
        self.load_recent(chat_id, n).map(|messages| {
            messages
                .into_iter()
                .map(SessionMessageRecord::from)
                .collect()
        })
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        unreachable!()
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        let mut ids = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
        {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.compact_sort();
        Ok(ids)
    }
}

#[derive(Default)]
struct StubMemoryStore {
    notes: Mutex<HashMap<String, String>>,
}

impl MemoryStore for StubMemoryStore {
    fn get_memory(&self) -> Result<String> {
        Ok(String::new())
    }

    fn set_memory(&self, _content: &str) -> Result<()> {
        unreachable!()
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        let mut names = self
            .notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        names.compact_sort_by(|a, b| b.cmp(a));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write_daily_note(&self, _name: &str, _content: &str) -> Result<()> {
        unreachable!()
    }
}

#[derive(Default)]
struct StubTurnLedgerStore {
    ledgers: Mutex<HashMap<String, TurnLedger>>,
}

impl TurnLedgerStore for StubTurnLedgerStore {
    fn get(&self, chat_id: &str) -> Result<Option<TurnLedger>> {
        Ok(self
            .ledgers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chat_id)
            .cloned())
    }

    fn set(&self, _chat_id: &str, _ledger: &TurnLedger) -> Result<()> {
        unreachable!()
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        unreachable!()
    }
}

#[test]
fn search_filters_sources_and_returns_roundtrip_locator() {
    let session_store = StubSessionStore::default();
    session_store
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            vec![
                SessionMessage::synthetic("user".to_string(), "讨论灯光自动化计划".to_string()),
                SessionMessage::synthetic(
                    "assistant".to_string(),
                    "已整理客厅灯光自动化方案".to_string(),
                ),
            ],
        );
    let memory_store = StubMemoryStore::default();
    memory_store
        .notes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "2026-04-02.md".to_string(),
            "今天把灯光自动化接入计划写进每日笔记".to_string(),
        );
    let turn_ledger_store = StubTurnLedgerStore::default();

    let hits = search_archive_records(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "灯光 自动化",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::DailyNote],
            limit: 4,
        },
    )
    .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, ArchiveRecordSource::DailyNote);
    assert!(hits[0].citation.contains("2026-04-02.md"));
    assert_eq!(
        hits[0].retrieval_trace.as_ref().map(|trace| trace.backend),
        Some(archive_search_backend_kind_fallback())
    );
    assert_eq!(
        ArchiveRecordLocator::parse_record_id(&hits[0].record_id),
        Some(hits[0].locator.clone())
    );
}

#[test]
fn detailed_search_reports_candidates_and_miss_reason() {
    let session_store = StubSessionStore::default();
    session_store
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            vec![SessionMessage::synthetic(
                "user".to_string(),
                "家庭网络重构计划".to_string(),
            )],
        );
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();

    let result = search_archive_records_detailed(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "zzqvv_no_match_2026",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::Transcript],
            limit: 4,
        },
    )
    .unwrap();

    assert!(result.report.candidate_count >= 1);
    let terms = collect_archive_match_terms("zzqvv_no_match_2026");
    let prepared = PreparedArchiveSearchQuery::new(
        ArchiveSearchQuery {
            query: "zzqvv_no_match_2026",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::Transcript],
            limit: 4,
        },
        &terms,
    );
    assert_eq!(
        build_archive_search_miss_reason(prepared, &terms, result.report.candidate_count, &[]),
        Some("no_substantive_archive_match".to_string())
    );
}

#[test]
fn live_archive_transcript_hit_preserves_structured_transcript_evidence_ref() {
    let session_store = StubSessionStore::default();
    let transcript_ref = TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: "space-a".to_string(),
        channel_id: "llm.gateway".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: "turn-a".to_string(),
        message_id: Some("message-a".to_string()),
        subject_id: Some("subject-default".to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };
    let mut record = SessionMessageRecord::from(SessionMessage::new(
        "message-a",
        "user",
        "当前主模型已经切到 OpenAI",
        10,
        10,
        "user",
        "human",
    ));
    record.transcript_ref = Some(transcript_ref.clone());
    session_store
        .records
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("chat-a".to_string(), vec![record]);
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();

    let hit = search_archive_records(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "OpenAI 主模型",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::Transcript],
            limit: 4,
        },
    )
    .unwrap()
    .into_iter()
    .next()
    .expect("structured transcript hit");
    let parsed = TranscriptEvidenceRef::parse_display_citation(&hit.citation)
        .expect("archive citation should stay structured");

    assert_eq!(parsed.memory_space_id, transcript_ref.memory_space_id);
    assert_eq!(parsed.channel_id, transcript_ref.channel_id);
    assert_eq!(parsed.conversation_id, transcript_ref.conversation_id);
    assert_eq!(parsed.turn_id, transcript_ref.turn_id);
    assert_eq!(parsed.message_id, transcript_ref.message_id);
}

#[test]
fn collect_archive_match_terms_keeps_cjk_windows() {
    let terms = collect_archive_match_terms("灯光自动化");
    assert!(terms.iter().any(|term| term == "灯光自动化"));
    assert!(terms.iter().any(|term| term == "灯光"));
    assert!(terms.iter().any(|term| term == "自动"));
}

#[test]
fn get_roundtrips_transcript_hit() {
    let session_store = StubSessionStore::default();
    session_store
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            vec![
                SessionMessage::synthetic(
                    "user".to_string(),
                    "先记录一下家庭网络重构方案".to_string(),
                ),
                SessionMessage::synthetic(
                    "assistant".to_string(),
                    "我已经整理了网络重构方案的关键节点".to_string(),
                ),
            ],
        );
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();

    let hit = search_archive_records(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "网络 重构",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: Some("chat-a"),
            sources: &[ArchiveRecordSource::Transcript],
            limit: 2,
        },
    )
    .unwrap()
    .into_iter()
    .next()
    .unwrap();

    let record = get_archive_record(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        &hit.locator,
        Some("重构"),
        512,
    )
    .unwrap()
    .unwrap();

    assert_eq!(record.record_id, hit.record_id);
    assert!(record.content.contains("网络重构方案"));
    assert!(record.excerpt.contains("重构"));
}

#[test]
fn transcript_locator_survives_recent_window_shift() {
    let session_store = StubSessionStore::default();
    session_store
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            vec![
                SessionMessage::synthetic("user".to_string(), "消息一".to_string()),
                SessionMessage::synthetic(
                    "assistant".to_string(),
                    "需要长期定位的消息".to_string(),
                ),
                SessionMessage::synthetic("user".to_string(), "消息三".to_string()),
            ],
        );
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();

    let hit = search_archive_records(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "长期 定位",
            preferred_chat_id: Some("chat-a"),
            chat_id_filter: Some("chat-a"),
            sources: &[ArchiveRecordSource::Transcript],
            limit: 2,
        },
    )
    .unwrap()
    .into_iter()
    .find(|candidate| candidate.title.contains("ASSISTANT"))
    .expect("transcript hit");

    session_store
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            vec![
                SessionMessage::synthetic(
                    "assistant".to_string(),
                    "需要长期定位的消息".to_string(),
                ),
                SessionMessage::synthetic("user".to_string(), "消息三".to_string()),
                SessionMessage::synthetic("assistant".to_string(), "新消息".to_string()),
            ],
        );

    let record = get_archive_record(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        &hit.locator,
        Some("定位"),
        512,
    )
    .unwrap()
    .expect("record after window shift");

    assert_eq!(record.record_id, hit.record_id);
    assert!(record.content.contains("需要长期定位的消息"));
}

struct FailingListSessionStore;

impl SessionStore for FailingListSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        unreachable!()
    }

    fn load_recent(&self, _chat_id: &str, _n: usize) -> Result<Vec<SessionMessage>> {
        Ok(Vec::new())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        unreachable!()
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Err(crate::error::Error::config(
            "archive_search_test",
            "session listing unavailable",
        ))
    }
}

#[test]
fn search_archive_records_surfaces_session_listing_failures() {
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();

    let error = search_archive_records(
        &FailingListSessionStore,
        &memory_store,
        &turn_ledger_store,
        ArchiveSearchQuery {
            query: "anything",
            preferred_chat_id: None,
            chat_id_filter: None,
            sources: &[ArchiveRecordSource::Transcript],
            limit: 2,
        },
    )
    .expect_err("archive search should surface store failure");

    assert_eq!(error.stage(), "archive_search_chat_ids");
}

#[cfg(feature = "sqlite-index")]
#[test]
fn archive_source_signature_changes_on_same_length_rewrite() {
    let root = std::env::temp_dir().join(format!(
        "archive_signature_rewrite_{}_{}",
        std::process::id(),
        crate::util::current_unix_ms()
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    let path = root.join("same-len.txt");
    std::fs::write(&path, b"abc123").expect("seed file");
    let first = scan_path_signature(&root).expect("first signature");

    std::fs::write(&path, b"xyz789").expect("rewrite file");
    let second = scan_path_signature(&root).expect("second signature");

    assert_ne!(first.3, second.3);

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn get_turn_log_checks_req_id() {
    let session_store = StubSessionStore::default();
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    turn_ledger_store
        .ledgers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "chat-a".to_string(),
            TurnLedger {
                req_id: "req-1".to_string(),
                reason: "need_verify_wifi".to_string(),
                user_preview: "帮我看看 WiFi 状态".to_string(),
                reply_preview: "已开始检查".to_string(),
                status: TurnLedgerStatus::Answered,
                updated_at_ms: 1_775_101_149_000,
                ..TurnLedger::default()
            },
        );

    let missing = get_archive_record(
        &session_store,
        &memory_store,
        &turn_ledger_store,
        &ArchiveRecordLocator {
            source: ArchiveRecordSource::TurnLog,
            memory_space_id: None,
            channel_id: None,
            conversation_id: None,
            turn_id: None,
            chat_id: Some("chat-a".to_string()),
            message_id: None,
            message_index: None,
            note_name: None,
            req_id: Some("req-2".to_string()),
        },
        None,
        512,
    )
    .unwrap();

    assert!(missing.is_none());
}

#[test]
fn render_turn_log_content_includes_observation_summary() {
    let content = render_turn_log_content(&TurnLedger {
        reason: "surface_finalization".to_string(),
        user_preview: "帮我继续查一下网络问题".to_string(),
        reply_preview: "我先给你恢复结论".to_string(),
        observation: Some(crate::memory::TurnObservationLedger {
            execution_class: crate::memory::TurnExecutionClass::ToolAssisted,
            deliberation_class: crate::memory::TurnDeliberationClass::HardReasoning,
            final_outcome: "surface_finalization".to_string(),
            pressure: crate::memory::TurnPersonaPressureLevel::Cautious,
            mode: crate::memory::TurnModeSnapshotLedger {
                current_mode: "normal".to_string(),
                allow_non_voice_outbound: true,
                allow_idle_self_runtime: true,
            },
            tool_path: crate::memory::TurnToolPathLedger {
                path: "surface_finalization".to_string(),
                tool_calls: 2,
                react_rounds: 2,
                current_primary_delivered: false,
            },
            blocker: Some(crate::memory::TurnBlockerLedger {
                kind: "retryable".to_string(),
                failed_calls: 1,
                total_calls: 1,
            }),
        }),
        ..TurnLedger::default()
    });

    assert!(content.contains("reason=surface_finalization"));
    assert!(content.contains("observation="));
    assert!(content.contains("Execution class: tool_assisted"));
    assert!(content.contains("Tool path: surface_finalization"));
    assert!(content.contains("Blocker: retryable 1/1"));
}
