use super::*;
use bm_core::memory::{
    search_archive_records_detailed, ArchiveSearchQuery, MemoryStore, SessionMessage, SessionStore,
    VolatileTurnLedgerStore,
};

const BAIT: &str = "oxidequartz archive marker";
const LIVE: &str = "indigocobalt active marker";

struct LegacyFiles {
    root: PathBuf,
    withdrawn: bool,
}

impl SessionStore for LegacyFiles {
    fn owns_state_directory_archive_sources(&self) -> bool {
        true
    }
    fn append(&self, _: &str, _: &str, _: &str) -> bm_core::Result<()> {
        unreachable!()
    }
    fn clear(&self, _: &str) -> bm_core::Result<()> {
        unreachable!()
    }
    fn list_chat_ids(&self) -> bm_core::Result<Vec<String>> {
        Ok(vec![CHAT.into()])
    }
    fn load_recent(&self, chat: &str, limit: usize) -> bm_core::Result<Vec<SessionMessage>> {
        if chat != CHAT || limit == 0 || self.withdrawn {
            return Ok(Vec::new());
        }
        let bytes = std::fs::read(self.root.join("s/bait.jsonl")).unwrap();
        Ok(vec![serde_json::from_slice(&bytes).unwrap()])
    }
}
impl MemoryStore for LegacyFiles {
    fn get_memory(&self) -> bm_core::Result<String> {
        Ok(String::new())
    }
    fn set_memory(&self, _: &str) -> bm_core::Result<()> {
        unreachable!()
    }
    fn list_daily_note_names(&self, _: usize) -> bm_core::Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn get_daily_note(&self, _: &str) -> bm_core::Result<String> {
        Ok(String::new())
    }
    fn write_daily_note(&self, _: &str, _: &str) -> bm_core::Result<()> {
        unreachable!()
    }
}

fn seed_readable_file_index(root: &Path) {
    std::fs::create_dir_all(root.join("s")).unwrap();
    let message = SessionMessage::new("old-message", "user", BAIT, 100, 100, "old-owner", "human");
    std::fs::write(
        root.join("s/bait.jsonl"),
        serde_json::to_vec(&message).unwrap(),
    )
    .unwrap();
    let mut files = LegacyFiles {
        root: root.to_owned(),
        withdrawn: false,
    };
    let result = search_archive_records_detailed(
        &files,
        &files,
        &VolatileTurnLedgerStore::new(4),
        ArchiveSearchQuery {
            query: "oxidequartz",
            preferred_chat_id: None,
            chat_id_filter: None,
            sources: &[],
            limit: 4,
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(result.report.backend).unwrap(),
        "sqlite_fts_hybrid"
    );
    assert!(result.hits.iter().any(|hit| hit.excerpt.contains(BAIT)));
    // The index remains byte-for-byte eligible for reuse while the live source
    // withholds the exact same locator. Exercise the FTS lookup on both reads.
    files.withdrawn = true;
    let withdrawn = search_archive_records_detailed(
        &files,
        &files,
        &VolatileTurnLedgerStore::new(4),
        ArchiveSearchQuery {
            query: "oxidequartz",
            preferred_chat_id: None,
            chat_id_filter: None,
            sources: &[],
            limit: 4,
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(withdrawn.report.backend).unwrap(),
        "sqlite_fts_hybrid"
    );
    assert!(withdrawn.hits.is_empty());
    let index = rusqlite::Connection::open_with_flags(
        root.join("memory/archive_index.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let stale: i64 = index.query_row("SELECT count(*) FROM archive_documents_fts WHERE archive_documents_fts MATCH 'oxidequartz'", [], |row| row.get(0)).unwrap();
    assert_eq!(stale, 1);
}

fn query(runtime: &MemoryRuntime, text: &str) -> bm_core::memory::WorkingRecallInspection {
    let result = runtime
        .recall(MemoryRecallRequest {
            query: text.into(),
            limit: 8,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
            temporal_operation: MemoryRecallTemporalOperation::Current,
        })
        .unwrap();
    assert_eq!(
        serde_json::to_value(result.working.archive_query_report.backend).unwrap(),
        "indexed_hybrid"
    );
    result.working
}

struct SummaryModel {
    withdraw_from: Option<PathBuf>,
}

impl bm_core::llm::LlmClient for SummaryModel {
    fn chat(
        &self,
        http: &mut dyn bm_core::llm::LlmHttpClient,
        system: &str,
        messages: &[bm_core::llm::Message],
        tools: Option<&[bm_core::llm::ToolSpec]>,
        choice: bm_core::llm::ToolChoicePolicy,
    ) -> bm_core::Result<bm_core::llm::LlmResponse> {
        if system.contains("conversation summarizer") {
            assert!(messages
                .iter()
                .any(|message| message.content.contains(LIVE)));
            assert!(messages
                .iter()
                .all(|message| !message.content.contains("private-saffron")));
            assert!(messages
                .iter()
                .all(|message| !message.content.contains("external-only-cobalt")));
            if let Some(path) = &self.withdraw_from {
                let other = open(path, Some("archive"));
                other.request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                    memory_space_id: other.memory_space_id().into(),
                    channel_id: CHANNEL.into(),
                    conversation_id: "archive".into(),
                    turn_id: Some("turn-24".into()),
                    transition: TranscriptLifecycleTransition::Mask,
                    reason: "withdraw while the summary model is running".into(),
                })?;
            }
            return Ok(bm_core::llm::LlmResponse {
                content: LIVE.into(),
                stop_reason: bm_core::llm::StopReason::EndTurn,
                tool_calls: None,
            });
        }
        bm_core::llm::LlmClient::chat(&LocalModel, http, system, messages, tools, choice)
    }
}

fn exported_contains(runtime: &MemoryRuntime, text: &str) -> bool {
    let mut cursor = None;
    loop {
        let result = runtime
            .export_transcript(MemoryTranscriptExportRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: CHANNEL.into(),
                conversation_id: "archive".into(),
                limit: 4,
                cursor,
            })
            .unwrap();
        if serde_json::to_string(&result.slice.turns)
            .unwrap()
            .contains(text)
        {
            return true;
        }
        let Some(next) = result.next_cursor else {
            return false;
        };
        cursor = Some(next);
    }
}

#[test]
fn governed_archive_does_not_create_or_consume_the_external_file_index() {
    let fixture = Fixture::create();
    let mode = std::env::var("BM_TEST_ARCHIVE_CHILD").ok();
    let Some(mode) = mode else {
        for variant in ["unset", "empty", "seeded"] {
            let root = fixture.root.join(variant);
            std::fs::create_dir(&root).unwrap();
            let mut process = std::process::Command::new(std::env::current_exe().unwrap());
            process.args(["--exact","legacy_archive::governed_archive_does_not_create_or_consume_the_external_file_index","--nocapture"])
                .env("BM_TEST_ARCHIVE_CHILD",variant).env("BM_TEST_ARCHIVE_ROOT",&root);
            if variant == "unset" {
                process.env_remove("BEETLE_MEMORY_STATE_DIR");
            } else {
                process.env("BEETLE_MEMORY_STATE_DIR", &root);
            }
            let output = process.output().unwrap();
            assert!(
                output.status.success(),
                "{variant}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };
    let root = PathBuf::from(std::env::var_os("BM_TEST_ARCHIVE_ROOT").unwrap());
    let side = root.join("memory/archive_index.sqlite3");
    let original = if mode == "seeded" {
        seed_readable_file_index(&root);
        Some(std::fs::read(&side).unwrap())
    } else {
        assert!(!side.exists());
        None
    };
    for transition in [
        TranscriptLifecycleTransition::Mask,
        TranscriptLifecycleTransition::DeleteRaw,
    ] {
        let path = fixture.root.join(format!("{transition:?}.sqlite3"));
        let runtime = open(&path, Some("archive"));
        for ordinal in 1..=23 {
            let mut input = turn(&runtime, "archive", ordinal);
            if ordinal == 22 {
                input.external_content_used = true;
                input.input_messages[0].content = "external-only-cobalt".into();
            }
            if ordinal == 23 {
                input.input_messages[0].content = "private-saffron".into();
                input.input_messages[0].authority = MemoryEvidenceAuthority::PrivateGardenInternal;
            }
            runtime
                .commit_transcript(MemoryTranscriptCommitRequest {
                    turn: input,
                    host_refs: Vec::new(),
                })
                .unwrap();
        }
        let mut input = turn(&runtime, "archive", 24);
        input.input_messages[0].content = LIVE.into();
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: input,
                host_refs: Vec::new(),
            })
            .unwrap();
        assert!(query(&runtime, "indigocobalt")
            .archive_hits
            .iter()
            .any(|h| h.excerpt.contains(LIVE)));
        assert!(query(&runtime, "oxidequartz")
            .archive_hits
            .iter()
            .all(|h| !h.excerpt.contains(BAIT)));
        let maintenance = runtime
            .maintain(
                &mut LocalModel,
                &SummaryModel {
                    withdraw_from: None,
                },
                MemoryMaintenanceRequest {
                    ingress: IngressKind::User,
                    user_content: String::new(),
                    reply_content: String::new(),
                    tool_calls: 0,
                    external_content_used: false,
                    pressure: PressureLevel::Normal,
                    mode_input: RuntimeLifecycleModeInput::default(),
                },
            )
            .unwrap();
        let refreshed = maintenance.report.expect("admitted public maintenance");
        assert!(matches!(
            refreshed.summary_result.unwrap(),
            bm_core::memory::SessionSummaryRefreshOutcome::Updated {
                used_fallback: false
            }
        ));
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let generated: String = db
            .query_row(
                "SELECT value_json FROM bm_kv WHERE namespace='session_summary' AND key=?1",
                [CHAT],
                |row| row.get(0),
            )
            .unwrap();
        assert!(generated.contains(LIVE));
        let request = MemoryConversationCompactionRequest {
            key: ConversationKey::new(runtime.memory_space_id(), CHANNEL, "archive").unwrap(),
            through_sequence: 24,
            request_governance: false,
            operation: MemoryMutationOperationIdentity::new(
                "compact-archive",
                runtime.memory_space_id(),
                runtime.subject_id(),
                &runtime.scoped_runtime().actor_subject_id,
                MemoryMutationOperationKind::ConversationCompaction,
            )
            .unwrap(),
        };
        runtime.compact_conversation(request.clone()).unwrap();
        let output = project(&runtime, 8);
        assert!(output
            .provider_payload()
            .system_memory_block()
            .contains(LIVE));
        assert!(output.provider_payload().recent_messages().is_empty());
        assert!(exported_contains(&runtime, LIVE));
        runtime
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: CHANNEL.into(),
                conversation_id: "archive".into(),
                turn_id: Some("turn-24".into()),
                transition,
                reason: "revoke archive source".into(),
            })
            .unwrap();
        drop(runtime);
        let reopened = open(&path, Some("archive"));
        let output = project(&reopened, 8);
        assert!(!output
            .provider_payload()
            .system_memory_block()
            .contains(LIVE));
        assert!(output
            .provider_payload()
            .recent_messages()
            .iter()
            .all(|m| !m.content.contains(LIVE)));
        assert!(!exported_contains(&reopened, LIVE));
        let after:i64=db.query_row("SELECT count(*) FROM bm_kv WHERE namespace IN ('session_summary','conversation_compaction_checkpoint') AND instr(value_json,?1)>0", [LIVE], |row| row.get(0)).unwrap();
        assert_eq!(after, 0);
        if let Ok(replay) = reopened.compact_conversation(request) {
            assert!(replay.replayed);
            assert!(!serde_json::to_string(&replay).unwrap().contains(LIVE));
        }
        for (term, marker) in [("indigocobalt", LIVE), ("oxidequartz", BAIT)] {
            assert!(query(&reopened, term)
                .archive_hits
                .iter()
                .all(|h| !h.excerpt.contains(marker)));
        }
    }
    if let Some(bytes) = original {
        assert_eq!(std::fs::read(side).unwrap(), bytes);
    } else {
        assert!(!side.exists());
    }
}

#[test]
fn withdrawing_a_turn_while_maintenance_is_summarizing_discards_the_late_response() {
    let fixture = Fixture::create();
    let path = fixture.root.join("summary-race.sqlite3");
    let runtime = open(&path, Some("archive"));
    for ordinal in 1..=24 {
        let mut input = turn(&runtime, "archive", ordinal);
        if ordinal == 24 {
            input.input_messages[0].content = LIVE.into();
        }
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: input,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    let maintenance = runtime
        .maintain(
            &mut LocalModel,
            &SummaryModel {
                withdraw_from: Some(path.clone()),
            },
            MemoryMaintenanceRequest {
                ingress: IngressKind::User,
                user_content: String::new(),
                reply_content: String::new(),
                tool_calls: 0,
                external_content_used: false,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
        )
        .unwrap()
        .report
        .unwrap();
    assert!(maintenance.summary_result.is_err());
    drop(runtime);
    let reopened = open(&path, Some("archive"));
    let output = project(&reopened, 8);
    assert!(!output
        .provider_payload()
        .system_memory_block()
        .contains(LIVE));
    assert!(output
        .provider_payload()
        .recent_messages()
        .iter()
        .all(|m| !m.content.contains(LIVE)));
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count: i64 = db.query_row("SELECT count(*) FROM bm_kv WHERE namespace='session_summary' AND instr(value_json,?1)>0", [LIVE], |r| r.get(0)).unwrap();
    assert_eq!(count, 0);
}
