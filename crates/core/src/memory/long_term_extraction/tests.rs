use super::*;
use crate::error::Result;
use crate::llm::{LlmModelCompat, LlmResponse};
use crate::memory::{
    LongTermMemoryEntry, MemoryPrivacyClass, MemoryStore, TurnLedger, TurnLedgerStatus,
    TurnLedgerStore,
};
use crate::platform::SkillStorage;
use std::sync::Mutex;

#[derive(Default)]
struct StubLongTermMemoryStore {
    recall_entries: Vec<LongTermMemoryEntry>,
    deleted_slots: Mutex<Vec<LongTermMemorySlot>>,
    upserted_drafts: Mutex<Vec<LongTermMemoryDraft>>,
    deleted_slot_result: bool,
    upsert_many_result: Option<usize>,
}

#[derive(Default)]
struct StubLongTermMemoryExtractionStateStore {
    state: Mutex<Option<LongTermMemoryExtractionState>>,
    clears: Mutex<u32>,
}

impl ScopedRecordStore<LongTermMemoryExtractionState> for StubLongTermMemoryExtractionStateStore {
    fn get(&self, _chat_id: &str) -> Result<Option<LongTermMemoryExtractionState>> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, _chat_id: &str, state: &LongTermMemoryExtractionState) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.clears.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(())
    }
}

#[derive(Default)]
struct StubSessionStore {
    recent: Vec<SessionMessage>,
    count: usize,
}

impl SessionStore for StubSessionStore {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        Ok(())
    }

    fn load_recent(&self, _chat_id: &str, limit: usize) -> Result<Vec<SessionMessage>> {
        Ok(self.recent.iter().take(limit).cloned().collect())
    }

    fn message_count(&self, _chat_id: &str) -> Result<usize> {
        Ok(self.count)
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StubSessionSummaryStore {
    value: Option<String>,
}

impl SessionSummaryStore for StubSessionSummaryStore {
    fn get(&self, _chat_id: &str) -> Result<Option<String>> {
        Ok(self.value.clone())
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubMemoryStore {
    daily_notes: Vec<(String, String)>,
}

impl MemoryStore for StubMemoryStore {
    fn get_memory(&self) -> Result<String> {
        Ok(String::new())
    }

    fn set_memory(&self, _content: &str) -> Result<()> {
        Ok(())
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        Ok(self
            .daily_notes
            .iter()
            .rev()
            .take(recent_n)
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .daily_notes
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, content)| content.clone())
            .unwrap_or_default())
    }

    fn write_daily_note(&self, _name: &str, _content: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubTurnLedgerStore {
    ledger: Option<TurnLedger>,
}

impl TurnLedgerStore for StubTurnLedgerStore {
    fn get(&self, _chat_id: &str) -> Result<Option<TurnLedger>> {
        Ok(self.ledger.clone())
    }

    fn set(&self, _chat_id: &str, _ledger: &TurnLedger) -> Result<()> {
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StubSkillStorage {
    writes: Mutex<Vec<(String, String)>>,
}

impl SkillStorage for StubSkillStorage {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self
            .writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self
            .writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, content)| content.as_bytes().to_vec())
            .unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        let mut guard = self.writes.lock().unwrap_or_else(|e| e.into_inner());
        let text = String::from_utf8_lossy(content).into_owned();
        if let Some(existing) = guard.iter_mut().find(|(candidate, _)| candidate == name) {
            existing.1 = text;
        } else {
            guard.push((name.to_string(), text));
        }
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(candidate, _)| candidate != name);
        Ok(())
    }
}

struct PanicLlmClient;

impl LlmClient for PanicLlmClient {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[crate::llm::ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        panic!("llm.chat should not be called in this test")
    }
}

#[derive(Default)]
struct DummyHttpClient;

impl LlmHttpClient for DummyHttpClient {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> Result<(u16, crate::platform::ResponseBody)> {
        Ok((200, crate::platform::ResponseBody::Heap(Vec::new())))
    }
}

impl LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], _now_secs: u64) -> Result<usize> {
        self.upserted_drafts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(drafts);
        Ok(self.upsert_many_result.unwrap_or(drafts.len()))
    }

    fn recall(
        &self,
        _query: &str,
        _source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self.recall_entries.iter().take(limit).cloned().collect())
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(self
            .recall_entries
            .iter()
            .find(|entry| entry.id == id)
            .cloned())
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self.recall_entries.iter().take(limit).cloned().collect())
    }

    fn count(&self) -> Result<usize> {
        Ok(self.recall_entries.len())
    }

    fn delete(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn delete_slot(&self, slot: &LongTermMemorySlot) -> Result<bool> {
        self.deleted_slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(slot.clone());
        Ok(self.deleted_slot_result)
    }
}

fn eligible_turn_input(after_count: usize) -> LongTermMemoryExtractionTurnInput<'static> {
    LongTermMemoryExtractionTurnInput {
        ingress: IngressKind::User,
        channel: "chat_channel",
        user_content: "我们现在的重点是把长期记忆提取调度改成 shared policy。",
        reply_content: "明白，这轮我会先审查调用链，然后把提取调度、脏标记和冷却状态统一收口。",
        after_count,
        pressure: PressureLevel::Normal,
        external_content_used: false,
    }
}

fn test_draft(
    kind: LongTermMemoryKind,
    topic: &str,
    content: &str,
    keywords: Vec<&str>,
    source_chat_id: Option<&str>,
) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: topic.to_string(),
        content: content.to_string(),
        keywords: keywords.into_iter().map(str::to_string).collect(),
        source_chat_id: source_chat_id.map(str::to_string),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::default(),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: None,
        observed_at: None,
        source_revision: None,
        governed_evidence_refs: Vec::new(),
    }
}

fn test_entry(
    id: &str,
    kind: LongTermMemoryKind,
    topic: &str,
    content: &str,
    keywords: Vec<&str>,
    source_chat_id: Option<&str>,
    created_at: u64,
    updated_at: u64,
) -> LongTermMemoryEntry {
    crate::memory::canonicalize_long_term_memory_entry(LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: id.to_string(),
        kind,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: topic.to_string(),
        content: content.to_string(),
        keywords: keywords.into_iter().map(str::to_string).collect(),
        source_chat_id: source_chat_id.map(str::to_string),
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::default(),
        confidence: crate::memory::LongTermMemoryConfidence::Medium,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: LongTermMemoryStaleHint::None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: 0,
        created_at,
        updated_at,
        observed_at: updated_at.max(created_at),
        last_confirmed_at: None,
        source_revision: None,
        owner_revision: 1,
        last_used_at: 0,
    })
    .unwrap()
}

#[test]
fn system_and_cron_turns_never_enqueue_extraction() {
    let system = evaluate_long_term_memory_extraction_turn(
        LongTermMemoryExtractionTurnInput {
            ingress: IngressKind::System,
            channel: "cron",
            user_content: "do work",
            reply_content: "ok",
            after_count: 12,
            pressure: PressureLevel::Normal,
            external_content_used: false,
        },
        None,
        MemoryProfile::Embedded,
    );
    assert!(!system.should_enqueue);
    assert_eq!(system.next_state, LongTermMemoryExtractionState::default());
}

#[test]
fn eligible_turn_enqueues_for_llm_semantic_governance() {
    let decision = evaluate_long_term_memory_extraction_turn(
        LongTermMemoryExtractionTurnInput {
            ingress: IngressKind::User,
            channel: "chat_channel",
            user_content: "继续",
            reply_content: "好，继续。",
            after_count: 8,
            pressure: PressureLevel::Normal,
            external_content_used: false,
        },
        None,
        MemoryProfile::Embedded,
    );
    assert!(decision.should_enqueue);
    assert_eq!(decision.next_state.dirty_turns, 1);
}

#[test]
fn short_profile_turn_enqueues_for_llm_semantic_decision() {
    let decision = evaluate_long_term_memory_extraction_turn(
        LongTermMemoryExtractionTurnInput {
            ingress: IngressKind::User,
            channel: "chat_channel",
            user_content: "以后叫我青川",
            reply_content: "好的，青川。",
            after_count: 2,
            pressure: PressureLevel::Normal,
            external_content_used: false,
        },
        None,
        MemoryProfile::Standard,
    );
    assert!(decision.should_enqueue);
    assert_eq!(decision.next_state.dirty_turns, 1);
}

#[test]
fn generic_preference_turn_enqueues_for_llm_semantic_decision() {
    let decision = evaluate_long_term_memory_extraction_turn(
        LongTermMemoryExtractionTurnInput {
            ingress: IngressKind::User,
            channel: "chat_channel",
            user_content: "记住：以后默认用中文简洁回答",
            reply_content: "好的，我会默认用中文并保持简洁。",
            after_count: 2,
            pressure: PressureLevel::Normal,
            external_content_used: false,
        },
        None,
        MemoryProfile::Standard,
    );
    assert!(decision.should_enqueue);
    assert_eq!(decision.next_state.dirty_turns, 1);
}

#[test]
fn extraction_admission_still_respects_external_content_gate() {
    let decision = evaluate_long_term_memory_extraction_turn(
        LongTermMemoryExtractionTurnInput {
            ingress: IngressKind::User,
            channel: "chat_channel",
            user_content: "记住外部资料里的这个结论",
            reply_content: "外部资料里的结论是稳定事实。",
            after_count: 2,
            pressure: PressureLevel::Normal,
            external_content_used: true,
        },
        None,
        MemoryProfile::Standard,
    );
    assert!(!decision.should_enqueue);
    assert_eq!(
        decision.next_state,
        LongTermMemoryExtractionState::default()
    );
}

#[test]
fn eligible_turn_enqueues_and_sets_pending() {
    let first = evaluate_long_term_memory_extraction_turn(
        eligible_turn_input(4),
        None,
        MemoryProfile::Embedded,
    );
    assert!(first.should_enqueue);
    assert_eq!(first.next_state.dirty_turns, 1);

    let second = evaluate_long_term_memory_extraction_turn(
        eligible_turn_input(10),
        Some(&first.next_state),
        MemoryProfile::Embedded,
    );
    assert!(second.should_enqueue);
    assert_eq!(second.next_state.dirty_turns, 2);

    let requested = mark_long_term_memory_extraction_requested(&second.next_state, 10);
    assert!(requested.pending);
    assert_eq!(requested.last_requested_at_count, 10);
}

#[test]
fn pending_state_blocks_duplicate_enqueue_until_processed() {
    let state = LongTermMemoryExtractionState {
        dirty_since_count: 4,
        dirty_turns: 2,
        last_requested_at_count: 10,
        last_processed_at_count: 0,
        pending: true,
    };
    let decision = evaluate_long_term_memory_extraction_turn(
        eligible_turn_input(16),
        Some(&state),
        MemoryProfile::Embedded,
    );
    assert!(!decision.should_enqueue);
}

#[test]
fn processed_state_clears_dirty_work_but_keeps_progress_marker() {
    let state = LongTermMemoryExtractionState {
        dirty_since_count: 4,
        dirty_turns: 2,
        last_requested_at_count: 10,
        last_processed_at_count: 0,
        pending: true,
    };
    let processed = mark_long_term_memory_extraction_processed(Some(&state), 12);
    assert!(!processed.pending);
    assert_eq!(processed.dirty_since_count, 0);
    assert_eq!(processed.dirty_turns, 0);
    assert_eq!(processed.last_processed_at_count, 12);
}

#[test]
fn deferred_state_clears_pending_but_keeps_dirty_work() {
    let state = LongTermMemoryExtractionState {
        dirty_since_count: 4,
        dirty_turns: 2,
        last_requested_at_count: 10,
        last_processed_at_count: 0,
        pending: true,
    };
    let deferred = mark_long_term_memory_extraction_deferred(Some(&state));
    assert!(!deferred.pending);
    assert_eq!(deferred.dirty_since_count, 4);
    assert_eq!(deferred.dirty_turns, 2);
}

#[test]
fn build_extraction_input_includes_summary_memory_and_recent_conversation() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "pref:response_style",
            LongTermMemoryKind::Preference,
            "response_style",
            "User prefers concise, direct answers.",
            vec!["concise"],
            Some("chat-1"),
            10,
            20,
        )],
        ..Default::default()
    };
    let recent = vec![
        SessionMessage::synthetic("user".to_string(), "最近我们在做长期记忆重构。".to_string()),
        SessionMessage::synthetic(
            "assistant".to_string(),
            "这轮先把提取输入和解析从 agent loop 里拆出去。".to_string(),
        ),
    ];
    let (y, m, d, _, _, _) = crate::util::epoch_to_ymdhms(crate::util::current_unix_secs());
    let today_note = format!("{y:04}-{m:02}-{d:02}.md");
    let archive_memory_store = StubMemoryStore {
        daily_notes: vec![(
            today_note,
            "Daily note: memory pipeline 收口仍是今天的主线。".to_string(),
        )],
    };
    let session_store = StubSessionStore {
        recent: recent.clone(),
        ..Default::default()
    };
    let turn_ledger_store = StubTurnLedgerStore {
        ledger: Some(TurnLedger {
            status: TurnLedgerStatus::Answered,
            reason: "memory grounding".to_string(),
            user_preview: "最近我们在做长期记忆重构。".to_string(),
            reply_preview: "这轮先把提取输入和解析从 agent loop 里拆出去。".to_string(),
            ..TurnLedger::default()
        }),
    };
    let archive_evidence = build_archive_evidence_block(
        &session_store,
        &archive_memory_store,
        &turn_ledger_store,
        "chat-1",
        "memory pipeline",
        768,
        MemoryProfile::Standard,
    );

    let input = build_long_term_memory_extraction_input(
        &store,
        "chat-1",
        &recent,
        Some("当前重点是 memory pipeline 收口。"),
        Some(
            "## Shared factual reconcile\n- response_style: action=reinforce; supports=2; conflicts=0; evidence=2 hits",
        ),
        archive_evidence.as_deref(),
        MemoryProfile::Standard,
    );

    assert!(input.contains("## Session summary"));
    assert!(input.contains("当前重点是 memory pipeline 收口。"));
    assert!(input.contains("## Existing memory slots"));
    assert!(input.contains("preference.response_style"));
    assert!(input.contains("## Shared factual reconcile"));
    assert!(input.contains("memory pipeline 收口仍是今天的主线"));
    assert!(input.contains("## Recent conversation"));
    assert!(input.contains("USER [source_authority=user_asserted]: 最近我们在做长期记忆重构。"));
    assert!(input.contains("ASSISTANT [source_authority=assistant_utterance]: 这轮先把提取输入和解析从 agent loop 里拆出去。"));
}

#[test]
fn embedded_extraction_input_omits_thick_archive_and_governance_grounding() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "pref:response_style",
            LongTermMemoryKind::Preference,
            "response_style",
            "用户偏好直接回答。",
            vec!["直接"],
            Some("chat-1"),
            10,
            20,
        )],
        ..Default::default()
    };
    let recent = vec![
        SessionMessage::synthetic(
            "user".to_string(),
            "以后这个项目都按当前发布闸口走。".to_string(),
        ),
        SessionMessage::synthetic(
            "assistant".to_string(),
            "我会把这个作为后续发布流程的长期约束。".to_string(),
        ),
    ];
    let input = build_long_term_memory_extraction_input(
        &store,
        "chat-1",
        &recent,
        Some("当前项目正在收口 ESP 长期记忆提取。"),
        Some("## Shared factual reconcile\n- thick governance evidence should stay out"),
        Some("## Archive evidence\n- thick archive evidence should stay out"),
        MemoryProfile::Embedded,
    );

    assert!(input.contains("## Session summary"));
    assert!(input.contains("## Existing memory slots"));
    assert!(input.contains("## Recent conversation"));
    assert!(!input.contains("## Shared factual reconcile"));
    assert!(!input.contains("## Archive evidence"));
    assert!(!input.contains("thick governance evidence should stay out"));
    assert!(!input.contains("thick archive evidence should stay out"));
}

#[test]
fn enrich_drafts_with_archive_evidence_attaches_structured_support() {
    let session_store = StubSessionStore {
        recent: vec![
            SessionMessage::synthetic(
                "user".to_string(),
                "当前主模型已经切到 OpenAI 了。".to_string(),
            ),
            SessionMessage::synthetic(
                "assistant".to_string(),
                "收到，这轮把主模型事实和证据一起写回 shared factual plane。".to_string(),
            ),
        ],
        count: 2,
    };
    let memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let mut drafts = vec![test_draft(
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai", "主模型"],
        Some("chat-1"),
    )];

    enrich_drafts_with_archive_evidence(
        &mut drafts,
        &session_store,
        &memory_store,
        &turn_ledger_store,
        "chat-1",
        &session_store.recent,
        None,
        200,
    );

    assert_eq!(drafts.len(), 1);
    assert!(!drafts[0].supporting_citations.is_empty());
    assert_eq!(
        drafts[0].evidence_count,
        Some(drafts[0].supporting_citations.len() as u32)
    );
    assert!(drafts[0].supporting_citations[0].starts_with("transcript:chat-1"));
}

#[test]
fn parse_extraction_response_skips_invalid_items_but_keeps_valid_ones() {
    let raw = r#"
    [
      {"op":"upsert","kind":"preference","topic":"response_style","content":"User prefers concise answers.","keywords":["concise"],"source_authority":"user_asserted"},
      {"op":"upsert","kind":"preference","content":"missing topic should be ignored"},
      {"op":"delete","kind":"task","topic":"current_focus"},
      {"op":"upsert","kind":"task","topic":"current_focus","content":"Continue memory redesign","keywords":["memory"],"source_authority":"user_asserted"}
    ]
    "#;
    let parsed = parse_long_term_memory_extraction_response(
        raw,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    );
    assert_eq!(parsed.upserts.len(), 2);
    assert_eq!(parsed.deletes.len(), 0);
    assert_eq!(parsed.upserts[0].topic, "response_style");
    assert_eq!(parsed.upserts[1].topic, "current_focus");
}

#[test]
fn strict_extraction_accepts_one_fenced_array_but_rejects_surrounding_prose() {
    let fenced = r#"```json
[{"plane":"factual","op":"upsert","kind":"preference","topic":"drink","content":"User prefers cold brew.","source_authority":"user_asserted"}]
```"#;
    let parsed = parse_long_term_memory_extraction_response_strict(
        fenced,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    )
    .unwrap();
    assert_eq!(parsed.upserts.len(), 1);
    assert_eq!(parsed.upserts[0].topic, "drink");

    let wrapped = format!("Here is the result:\n{fenced}");
    assert!(parse_long_term_memory_extraction_response_strict(
        &wrapped,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    )
    .is_err());
}

#[test]
fn llm_extraction_never_infers_canonical_entities_from_text_or_unknown_fields() {
    let raw = r#"
    [
      {
        "op":"upsert",
        "kind":"project",
        "topic":"agent_memory",
        "content":"Alice maintains the Agent Memory repository.",
        "keywords":["Alice","repository"],
        "canonical_entities":[{"kind":"person","canonical_id":"alice"}],
        "source_authority":"user_asserted"
      }
    ]
    "#;

    let parsed = parse_long_term_memory_extraction_response(
        raw,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    );

    assert_eq!(parsed.upserts.len(), 1);
    assert!(parsed.upserts[0].canonical_entities.is_empty());
}

#[test]
fn parse_extraction_response_keeps_last_action_per_slot() {
    let raw = r#"
    [
      {"op":"delete","kind":"task","topic":"current_focus"},
      {"op":"upsert","kind":"task","topic":"current_focus","content":"Continue memory redesign","keywords":["memory"],"source_authority":"user_asserted"},
      {"op":"upsert","kind":"profile","topic":"user_name","content":"甲壳虫","source_authority":"user_asserted"},
      {"op":"delete","kind":"profile","topic":"user_name"}
    ]
    "#;
    let parsed = parse_long_term_memory_extraction_response(
        raw,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    );
    assert_eq!(parsed.upserts.len(), 1);
    assert_eq!(parsed.deletes.len(), 1);
    assert_eq!(parsed.upserts[0].topic, "current_focus");
    assert_eq!(parsed.deletes[0].topic, "user_name");
}

#[test]
fn apply_extraction_runs_deletes_then_upserts() {
    let store = StubLongTermMemoryStore {
        deleted_slot_result: true,
        ..Default::default()
    };
    let skill_storage = StubSkillStorage::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Project,
            "current_project",
            "Rebuild the memory pipeline.",
            vec!["memory"],
            Some("chat-1"),
        )],
        deletes: vec![LongTermMemorySlot {
            scope: None,
            kind: LongTermMemoryKind::Task,
            topic: "old_focus".to_string(),
        }],
        skill_writes: vec![],
    };

    let changed =
        apply_long_term_memory_extraction(&store, &skill_storage, &extraction, 100).unwrap();

    assert_eq!(changed, 2);
    assert_eq!(
        store
            .deleted_slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        1
    );
    assert_eq!(
        store
            .upserted_drafts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        1
    );
}

#[test]
fn apply_extraction_uses_store_changed_count_for_upserts() {
    let store = StubLongTermMemoryStore {
        upsert_many_result: Some(0),
        ..Default::default()
    };
    let skill_storage = StubSkillStorage::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Fact,
            "release_phase",
            "Long-term extraction pipeline is shared.",
            vec![],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let changed =
        apply_long_term_memory_extraction(&store, &skill_storage, &extraction, 100).unwrap();

    assert_eq!(changed, 0);
    assert_eq!(
        store
            .upserted_drafts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        1
    );
}

#[test]
fn apply_extraction_rejects_weak_skill_write_before_upsert() {
    let store = StubLongTermMemoryStore::default();
    let skill_storage = StubSkillStorage::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![],
        deletes: vec![],
        skill_writes: vec![RuntimeSkillWrite {
            name: String::new(),
            topic: "owner_timezone".to_string(),
            title: "Owner timezone".to_string(),
            summary: "Timezone note".to_string(),
            content: "Owner timezone is Asia/Shanghai.".to_string(),
            citations: Vec::new(),
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 100,
        }],
    };

    let changed =
        apply_long_term_memory_extraction(&store, &skill_storage, &extraction, 100).unwrap();

    assert_eq!(changed, 0);
    assert!(skill_storage.list_names().unwrap().is_empty());
}

#[test]
fn prepare_extraction_reuses_existing_slot_for_nearby_topic() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-existing",
            LongTermMemoryKind::Project,
            "current_project",
            "We are improving the Beetle memory pipeline on Linux.",
            vec!["beetle", "memory", "linux"],
            Some("chat-1"),
            1,
            10,
        )],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Project,
            "memory_pipeline_focus",
            "The Beetle memory pipeline on Linux is the current project focus.",
            vec!["beetle", "linux"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "current_project");
}

#[test]
fn prepare_extraction_drops_short_non_durable_fact() {
    let store = StubLongTermMemoryStore::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Fact,
            "tmp",
            "ok",
            vec![],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert!(prepared.upserts.is_empty());
    assert!(prepared.deletes.is_empty());
}

#[test]
fn prepare_extraction_drops_sensitive_content() {
    let store = StubLongTermMemoryStore::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Constraint,
            "service_token",
            "api_key: sk-1234abcdef",
            vec!["token"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert!(prepared.upserts.is_empty());
    assert!(prepared.deletes.is_empty());
}

#[test]
fn prepare_extraction_keeps_short_profile_value() {
    let store = StubLongTermMemoryStore::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Profile,
            "user_name",
            "甲壳虫",
            vec![],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].content, "甲壳虫");
}

#[test]
fn prepare_extraction_keeps_multilingual_preference() {
    let store = StubLongTermMemoryStore::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Preference,
            "response_language",
            "用户偏好中文和 English 混合回答。",
            vec!["中文", "english"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "response_language");
}

#[test]
fn prepare_extraction_keeps_short_cjk_preference_and_constraint() {
    let store = StubLongTermMemoryStore::default();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![
            test_draft(
                LongTermMemoryKind::Preference,
                "response_style",
                "别废话",
                vec![],
                Some("chat-1"),
            ),
            test_draft(
                LongTermMemoryKind::Constraint,
                "network_access",
                "别联网",
                vec![],
                Some("chat-1"),
            ),
        ],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 2);
    assert_eq!(prepared.upserts[0].content, "别废话");
    assert_eq!(prepared.upserts[1].content, "别联网");
}

#[test]
fn prepare_extraction_drops_delete_when_same_slot_is_upserted() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-existing",
            LongTermMemoryKind::Task,
            "current_focus",
            "Continue memory redesign",
            vec!["memory"],
            Some("chat-1"),
            1,
            10,
        )],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Task,
            "memory_focus",
            "Continue memory redesign",
            vec!["memory"],
            Some("chat-1"),
        )],
        deletes: vec![LongTermMemorySlot {
            scope: None,
            kind: LongTermMemoryKind::Task,
            topic: "current_focus".to_string(),
        }],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert!(prepared.upserts.is_empty());
    assert!(prepared.deletes.is_empty());
}

#[test]
fn prepare_extraction_keeps_same_slot_reinforcement_when_evidence_exists() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-existing",
            LongTermMemoryKind::Fact,
            "primary_llm",
            "当前主模型是 OpenAI。",
            vec!["openai"],
            Some("chat-1"),
            1,
            10,
        )],
        ..Default::default()
    };
    let mut draft = test_draft(
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai"],
        Some("chat-1"),
    );
    draft.supporting_citations = vec!["transcript:chat-1#message=0".to_string()];
    draft.provenance.source_authority = MemoryEvidenceAuthority::UserAsserted;
    draft.evidence_count = Some(1);
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![draft],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "primary_llm");
    assert_eq!(prepared.upserts[0].evidence_count, Some(1));
}

#[test]
fn prepare_extraction_reuses_single_active_project_slot_on_context_switch() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-project",
            LongTermMemoryKind::Project,
            "current_project",
            "当前项目是收口 ESP 侧长期记忆。",
            vec!["esp", "记忆"],
            Some("chat-1"),
            1,
            20,
        )],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Project,
            "linux_agent_loop",
            "当前项目切到 Linux 侧 agent loop 和长期记忆收口。",
            vec!["linux", "agent"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "current_project");
}

#[test]
fn prepare_extraction_reuses_current_unscoped_project_slot() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-legacy",
            LongTermMemoryKind::Project,
            "current_project",
            "当前项目是 Beetle 长期记忆收口。",
            vec!["beetle"],
            None,
            1,
            10,
        )],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Project,
            "memory_work",
            "当前项目切到 Beetle Linux 侧长期记忆收口。",
            vec!["linux", "beetle"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "current_project");
}

#[test]
fn extraction_deletes_parallel_conflicting_slot_only_after_upsert_admission() {
    let mut store = StubLongTermMemoryStore {
        recall_entries: vec![
            test_entry(
                "ltm-1",
                LongTermMemoryKind::Preference,
                "response_style",
                "用户偏好直接、简洁的回答。",
                vec!["直接"],
                Some("chat-1"),
                1,
                10,
            ),
            test_entry(
                "ltm-2",
                LongTermMemoryKind::Preference,
                "reply_style",
                "用户偏好直接、简洁的回答。",
                vec!["简洁"],
                Some("chat-1"),
                2,
                9,
            ),
        ],
        ..Default::default()
    };
    for entry in &mut store.recall_entries {
        entry.id = LongTermMemorySlot {
            scope: entry
                .subject_visibility
                .private_scope()
                .cloned()
                .map(Box::new),
            kind: entry.kind.clone(),
            topic: entry.topic.clone(),
        }
        .stable_id()
        .unwrap();
    }
    let duplicate_id = store.recall_entries[1].id.clone();
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Preference,
            "response_style_new",
            "用户现在偏好更详细、但仍直接的回答。",
            vec!["详细", "直接"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "response_style");
    assert!(prepared.deletes.is_empty());
    let skills = StubSkillStorage::default();
    let accepted =
        plan_long_term_memory_extraction_with_report(&store, &skills, &prepared, 30).unwrap();
    assert_eq!(accepted.accepted_entries.len(), 1);
    assert_eq!(accepted.deleted_entry_ids, vec![duplicate_id]);
    assert_eq!(accepted.deleted_slots[0].topic, "reply_style");

    store.recall_entries[1].control_barrier_scope_revision = Some(7);
    let protected_duplicate =
        plan_long_term_memory_extraction_with_report(&store, &skills, &prepared, 30).unwrap();
    assert_eq!(protected_duplicate.accepted_entries.len(), 1);
    assert!(protected_duplicate.deleted_entry_ids.is_empty());
    assert_eq!(protected_duplicate.rejected_deletions.len(), 1);
    assert_eq!(
        protected_duplicate.rejected_deletions[0].0,
        store.recall_entries[1].id
    );

    store.recall_entries[0].control_barrier_scope_revision = Some(7);
    let rejected =
        plan_long_term_memory_extraction_with_report(&store, &skills, &prepared, 30).unwrap();
    assert!(rejected.accepted_entries.is_empty());
    assert!(!rejected.rejected_causal_upserts.is_empty());
    assert!(rejected.deleted_entry_ids.is_empty());
    assert!(rejected.deleted_slots.is_empty());
    assert_eq!(rejected.changed, 0);
}

#[test]
fn prepare_extraction_does_not_delete_distinct_preference_slots() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![
            test_entry(
                "ltm-1",
                LongTermMemoryKind::Preference,
                "response_style",
                "用户偏好直接回答。",
                vec!["直接"],
                Some("chat-1"),
                1,
                10,
            ),
            test_entry(
                "ltm-2",
                LongTermMemoryKind::Preference,
                "response_language",
                "用户偏好中文回答。",
                vec!["中文"],
                Some("chat-1"),
                2,
                9,
            ),
        ],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Preference,
            "response_style_new",
            "用户现在偏好更详细、但仍直接的回答。",
            vec!["详细", "直接"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "response_style");
    assert!(prepared.deletes.is_empty());
}

#[test]
fn prepare_extraction_maps_corrected_fact_to_existing_slot() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-fact",
            LongTermMemoryKind::Fact,
            "primary_llm",
            "当前主模型是 Gemini。",
            vec!["gemini", "模型"],
            Some("chat-1"),
            1,
            10,
        )],
        ..Default::default()
    };
    let extraction = ParsedLongTermMemoryExtraction {
        upserts: vec![test_draft(
            LongTermMemoryKind::Fact,
            "main_model_provider",
            "当前主模型改为 OpenAI。",
            vec!["openai", "模型"],
            Some("chat-1"),
        )],
        deletes: vec![],
        skill_writes: vec![],
    };

    let prepared = prepare_long_term_memory_extraction(&store, &extraction, "chat-1");

    assert_eq!(prepared.upserts.len(), 1);
    assert_eq!(prepared.upserts[0].topic, "primary_llm");
}

#[test]
fn refresh_outcome_persist_clears_default_state() {
    let store = StubLongTermMemoryExtractionStateStore::default();
    let outcome = LongTermMemoryRefreshOutcome::Processed {
        previous_state: Some(LongTermMemoryExtractionState {
            dirty_since_count: 4,
            dirty_turns: 1,
            last_requested_at_count: 8,
            last_processed_at_count: 0,
            pending: true,
        }),
        next_state: LongTermMemoryExtractionState::default(),
        changed_count: 0,
        apply_report: LongTermMemoryExtractionApplyReport::default(),
    };

    outcome.persist(&store, "chat-1");

    assert!(store
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none());
    assert_eq!(*store.clears.lock().unwrap_or_else(|e| e.into_inner()), 1);
}

#[test]
fn refresh_runner_defers_without_hitting_llm_when_pressure_is_not_normal() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let extraction_state_store = StubLongTermMemoryExtractionStateStore {
        state: Mutex::new(Some(LongTermMemoryExtractionState {
            dirty_since_count: 4,
            dirty_turns: 2,
            last_requested_at_count: 10,
            last_processed_at_count: 0,
            pending: true,
        })),
        ..Default::default()
    };
    let skill_storage = StubSkillStorage::default();
    let ctx = LongTermMemoryRefreshContext {
        memory_store: &archive_memory_store,
        session_store: &session_store,
        session_summary_store: &summary_store,
        canonical_turn_only: false,
        long_term_memory_store: &memory_store,
        extraction_state_store: &extraction_state_store,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        source_scope: crate::memory::PrivateFactScope::resolve(
            &crate::memory::SubjectRegistry::single_agent_default("test-owner", "test-agent")
                .unwrap(),
            &crate::memory::SubjectScopedRuntime::single_agent_default(
                "test-owner",
                "test-agent",
                None,
            )
            .unwrap(),
        )
        .unwrap(),
        draft_admission_policy: None,
    };
    let mut http = DummyHttpClient;
    let outcome = run_long_term_memory_refresh(
        &mut http,
        &PanicLlmClient,
        ctx,
        "chat-1",
        PressureLevel::Cautious,
        MemoryProfile::Embedded,
    );

    match outcome {
        LongTermMemoryRefreshOutcome::Deferred {
            previous_state,
            next_state,
        } => {
            assert!(previous_state.is_some());
            assert!(!next_state.pending);
            assert_eq!(next_state.dirty_since_count, 4);
            assert_eq!(next_state.dirty_turns, 2);
        }
        LongTermMemoryRefreshOutcome::Processed { .. }
        | LongTermMemoryRefreshOutcome::Failed { .. } => {
            panic!("expected deferred refresh outcome")
        }
    }
}

#[test]
fn extraction_prompt_retains_prefix_and_guides_bounded_semantic_keywords() {
    assert!(
        LONG_TERM_MEMORY_EXTRACTION_SYSTEM_PROMPT.starts_with("You extract durable memory updates"),
        "extraction prompt must keep its stable leading prefix"
    );
    assert!(LONG_TERM_MEMORY_EXTRACTION_SYSTEM_PROMPT
        .contains("4 to 8 short retrieval anchor keywords"));
    let raw = r#"[{
        "plane": "factual",
        "op": "upsert",
        "kind": "constraint",
        "topic": "饮食禁忌",
        "content": "对花生严重过敏。",
        "source_authority": "user_asserted",
        "keywords": ["忌口", "饮食限制", "聚餐点菜", "坚果", "peanut"]
    }]"#;
    let parsed = parse_long_term_memory_extraction_response(
        raw,
        "chat-1",
        &MemorySubjectVisibilityPolicy::AllSubjects,
    );
    assert_eq!(parsed.upserts.len(), 1);
    assert!(parsed.upserts[0].keywords.contains(&"忌口".to_string()));
    assert!(parsed.upserts[0].keywords.contains(&"peanut".to_string()));
    assert!(parsed.upserts[0].keywords.len() <= crate::memory::MAX_LONG_TERM_MEMORY_KEYWORDS);
}
