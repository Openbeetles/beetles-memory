use super::*;
use crate::error::Result;

#[derive(Clone, Default)]
struct StubLongTermMemoryStore {
    recall_entries: Vec<LongTermMemoryEntry>,
    list_entries: Vec<LongTermMemoryEntry>,
}

impl LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(&self, _drafts: &[LongTermMemoryDraft], _now_secs: u64) -> Result<usize> {
        Ok(0)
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
            .chain(self.list_entries.iter())
            .find(|entry| entry.id == id)
            .cloned())
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(self.list_entries.iter().take(limit).cloned().collect())
    }

    fn delete(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn delete_slot(&self, _slot: &LongTermMemorySlot) -> Result<bool> {
        Ok(false)
    }

    fn count(&self) -> Result<usize> {
        Ok(self
            .recall_entries
            .len()
            .saturating_add(self.list_entries.len()))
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

#[allow(clippy::too_many_arguments)]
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
    canonicalize_long_term_memory_entry(LongTermMemoryEntry {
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
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::default(),
        confidence: LongTermMemoryConfidence::Medium,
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
fn normalizes_long_term_memory_draft() {
    let draft = test_draft(
        LongTermMemoryKind::Preference,
        "response_style",
        "  User prefers concise answers.  ",
        vec![" concise ", "STYLE", "STYLE"],
        Some(" chat "),
    );

    let normalized = draft.normalized().unwrap();
    assert_eq!(normalized.topic, "response_style");
    assert_eq!(normalized.content, "User prefers concise answers.");
    assert_eq!(normalized.keywords, vec!["concise", "style"]);
    assert_eq!(normalized.source_chat_id.as_deref(), Some("chat"));
}

#[test]
fn stable_id_is_deterministic() {
    let draft = test_draft(
        LongTermMemoryKind::Project,
        "current_project",
        "We are building Beetle on ESP and Linux",
        vec!["beetle"],
        None,
    );

    assert_eq!(draft.stable_id(), draft.stable_id());
}

#[test]
fn slot_stable_id_matches_draft_slot() {
    let draft = test_draft(
        LongTermMemoryKind::Profile,
        "user_name",
        "甲壳虫",
        vec![],
        None,
    );
    let slot = LongTermMemorySlot {
        scope: None,
        kind: LongTermMemoryKind::Profile,
        topic: "user_name".to_string(),
    };

    assert_eq!(draft.stable_id(), slot.stable_id());
}

#[test]
fn parses_explicit_slot_query_syntax() {
    let slot = parse_explicit_long_term_slot_query("project:Current Project").unwrap();
    assert_eq!(slot.kind, LongTermMemoryKind::Project);
    assert_eq!(slot.topic, "current_project");
}

#[test]
fn parses_prefixed_and_dotted_slot_query_syntax() {
    let prefixed = parse_explicit_long_term_slot_query("slot relationship:owner relation").unwrap();
    assert_eq!(prefixed.kind, LongTermMemoryKind::Relationship);
    assert_eq!(prefixed.topic, "owner_relation");

    let dotted = parse_explicit_long_term_slot_query("[profile.user name]").unwrap();
    assert_eq!(dotted.kind, LongTermMemoryKind::Profile);
    assert_eq!(dotted.topic, "user_name");
}

#[test]
fn default_query_filters_slot_scope_and_freshness() {
    let now_secs = crate::util::current_unix_secs();
    let mut project = test_entry(
        "ltm-1",
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle runtime.",
        vec!["runtime"],
        Some("chat-a"),
        now_secs.saturating_sub(60),
        now_secs.saturating_sub(30),
    );
    project.source_scope = LongTermMemorySourceScope::Chat;
    project.freshness = LongTermMemoryFreshness::Dynamic;
    let mut fact = test_entry(
        "ltm-2",
        LongTermMemoryKind::Fact,
        "primary_llm",
        "Current primary model is OpenAI.",
        vec!["openai"],
        None,
        now_secs.saturating_sub(60),
        now_secs.saturating_sub(20),
    );
    fact.source_scope = LongTermMemorySourceScope::World;
    let store = StubLongTermMemoryStore {
        recall_entries: Vec::new(),
        list_entries: vec![fact, project.clone()],
    };

    let items = LongTermMemoryStore::query(
        &store,
        &LongTermMemoryQuery {
            kind: Some(LongTermMemoryKind::Project),
            topic: Some("current_project".to_string()),
            source_scope: Some(LongTermMemorySourceScope::Chat),
            source_chat_id: Some("chat-a".to_string()),
            freshness: Some(LongTermMemoryFreshness::Dynamic),
            include_stale: false,
            limit: 4,
        },
    )
    .unwrap();

    assert_eq!(items, vec![project]);
}

#[test]
fn structured_query_filters_before_applying_the_result_limit() {
    let now_secs = crate::util::current_unix_secs();
    let mut entries = (0..120)
        .map(|index| {
            test_entry(
                &format!("hidden-{index}"),
                LongTermMemoryKind::Fact,
                &format!("hidden_topic_{index}"),
                "A non-matching record occupies the front of the source scan.",
                Vec::new(),
                None,
                now_secs.saturating_sub(index),
                now_secs.saturating_sub(index),
            )
        })
        .collect::<Vec<_>>();
    let visible = test_entry(
        "visible-after-source-ceiling",
        LongTermMemoryKind::Project,
        "visible_after_source_ceiling",
        "The matching record must survive source scans larger than 96.",
        Vec::new(),
        None,
        now_secs.saturating_sub(500),
        now_secs.saturating_sub(500),
    );
    entries.push(visible.clone());

    let result = LongTermMemoryQuery {
        kind: Some(LongTermMemoryKind::Project),
        limit: 1,
        ..LongTermMemoryQuery::default()
    }
    .filter_sort_entries(entries, now_secs);

    assert_eq!(result, vec![visible]);
}

#[test]
fn recall_score_matches_cjk_terms() {
    let entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Project,
        "长期记忆设计",
        "当前项目重点是长期记忆与 Linux 体验",
        vec!["长期记忆", "linux"],
        None,
        0,
        0,
    );

    assert!(score_long_term_memory_recall("记忆这块怎么设计", None, 0, &entry) > 0);
}

#[test]
fn renders_long_term_memory_block() {
    let block = render_long_term_memory_block(
        &[test_entry(
            "ltm-1",
            LongTermMemoryKind::Preference,
            "response_style",
            "User prefers direct technical answers.",
            vec!["direct", "technical"],
            None,
            0,
            0,
        )],
        256,
    )
    .unwrap();

    assert!(block.contains("I remember: User prefers direct technical answers."));
    assert!(!block.contains("preference:response_style"));
}

#[test]
fn canonicalize_long_term_memory_entry_fills_updated_at() {
    let entry = canonicalize_long_term_memory_entry(LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: "ltm-1".to_string(),
        kind: LongTermMemoryKind::Profile,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: " user name ".to_string(),
        content: "甲壳虫".to_string(),
        keywords: vec!["名字".to_string()],
        source_chat_id: None,
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::default(),
        confidence: LongTermMemoryConfidence::Medium,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: LongTermMemoryStaleHint::None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: 0,
        created_at: 42,
        updated_at: 0,
        observed_at: 0,
        last_confirmed_at: Some(0),
        source_revision: None,
        owner_revision: 1,
        last_used_at: 0,
    })
    .unwrap();

    assert_eq!(entry.topic, "user_name");
    assert_eq!(entry.updated_at, 42);
}

#[test]
fn canonicalize_long_term_memory_entry_rejects_missing_typed_topic() {
    let entry = canonicalize_long_term_memory_entry(LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: "ltm-1".to_string(),
        kind: LongTermMemoryKind::Fact,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: String::new(),
        content: "User lives in Shenzhen".to_string(),
        keywords: vec!["location".to_string()],
        source_chat_id: None,
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::default(),
        confidence: LongTermMemoryConfidence::Medium,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: LongTermMemoryStaleHint::None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: 0,
        created_at: 1,
        updated_at: 0,
        observed_at: 0,
        last_confirmed_at: Some(0),
        source_revision: None,
        owner_revision: 1,
        last_used_at: 0,
    });

    assert!(entry.is_none());
}

#[test]
fn stable_id_uses_topic_so_same_slot_can_update() {
    let a = test_draft(
        LongTermMemoryKind::Preference,
        "response_style",
        "User prefers concise answers.",
        vec!["concise"],
        None,
    );
    let b = test_draft(
        LongTermMemoryKind::Preference,
        "response_style",
        "User now prefers detailed answers.",
        vec!["detailed"],
        None,
    );

    assert_eq!(a.stable_id(), b.stable_id());
}

#[test]
fn merge_long_term_memory_entry_overwrites_same_slot_content() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Preference,
        "response_style",
        "User prefers concise answers.",
        vec!["concise"],
        Some("chat-a"),
        10,
        10,
    );
    let draft = test_draft(
        LongTermMemoryKind::Preference,
        "response_style",
        "User now prefers detailed answers.",
        vec!["detailed"],
        Some("chat-b"),
    );

    assert!(merge_long_term_memory_entry(&mut entry, &draft, 20));
    assert_eq!(entry.content, "User now prefers detailed answers.");
    assert_eq!(entry.keywords, vec!["detailed"]);
    assert_eq!(entry.source_chat_id.as_deref(), Some("chat-b"));
    assert_eq!(entry.created_at, 10);
    assert_eq!(entry.updated_at, 20);
}

#[test]
fn merge_long_term_memory_entry_preserves_source_chat_when_draft_has_none() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle memory.",
        vec!["beetle"],
        Some("chat-a"),
        10,
        10,
    );
    let draft = test_draft(
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle runtime.",
        vec!["runtime"],
        None,
    );

    assert!(merge_long_term_memory_entry(&mut entry, &draft, 20));
    assert_eq!(entry.source_chat_id.as_deref(), Some("chat-a"));
}

#[test]
fn merge_long_term_memory_entry_merges_keywords_when_content_is_unchanged() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai"],
        Some("chat-a"),
        10,
        10,
    );
    let draft = test_draft(
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["模型"],
        Some("chat-a"),
    );

    assert!(merge_long_term_memory_entry(&mut entry, &draft, 20));
    assert_eq!(entry.keywords, vec!["openai", "模型"]);
    assert_eq!(entry.content, "当前主模型是 OpenAI。");
}

#[test]
fn merge_long_term_memory_entry_reinforces_same_content_with_archive_evidence() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai"],
        Some("chat-a"),
        10,
        10,
    );
    entry.supporting_citations = vec!["transcript:chat-a#message=1".to_string()];
    entry.evidence_count = 1;
    entry.last_confirmed_at = Some(10);
    entry.provenance = LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted);
    let mut draft = test_draft(
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["模型"],
        Some("chat-a"),
    );
    draft.supporting_citations = vec![
        "daily_note:2026-04-02.md".to_string(),
        "transcript:chat-a#message=1".to_string(),
    ];
    draft.evidence_count = Some(2);
    draft.provenance = LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted);

    assert!(merge_long_term_memory_entry(&mut entry, &draft, 30));
    assert_eq!(entry.supporting_citations.len(), 2);
    assert_eq!(entry.evidence_count, 2);
    assert_eq!(entry.last_confirmed_at, Some(10));
}

#[test]
fn merge_long_term_memory_entry_rejects_lower_confidence_overwrite() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Fact,
        "timezone",
        "User timezone is Asia/Shanghai.",
        vec!["timezone"],
        Some("chat-a"),
        10,
        10,
    );
    entry.confidence = LongTermMemoryConfidence::High;
    entry.source_revision = Some(8);
    entry.observed_at = 10;
    let mut draft = test_draft(
        LongTermMemoryKind::Fact,
        "timezone",
        "User timezone is UTC.",
        vec!["utc"],
        Some("chat-a"),
    );
    draft.confidence = Some(LongTermMemoryConfidence::Low);
    draft.observed_at = Some(20);
    draft.source_revision = Some(9);

    assert!(!merge_long_term_memory_entry(&mut entry, &draft, 20));
    assert_eq!(entry.content, "User timezone is Asia/Shanghai.");
    assert_eq!(entry.confidence, LongTermMemoryConfidence::High);
    assert_eq!(entry.source_revision, Some(8));
    assert_eq!(entry.stale_hint, LongTermMemoryStaleHint::None);
}

#[test]
fn merge_long_term_memory_entry_rejects_older_revision_overwrite() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle runtime.",
        vec!["runtime"],
        Some("chat-a"),
        10,
        10,
    );
    entry.source_revision = Some(12);
    entry.observed_at = 30;
    let mut draft = test_draft(
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle memory.",
        vec!["memory"],
        Some("chat-a"),
    );
    draft.confidence = Some(LongTermMemoryConfidence::High);
    draft.observed_at = Some(20);
    draft.source_revision = Some(10);

    assert!(!merge_long_term_memory_entry(&mut entry, &draft, 40));
    assert_eq!(entry.content, "Current project is Beetle runtime.");
    assert_eq!(entry.source_revision, Some(12));
    assert_eq!(entry.observed_at, 30);
}

#[test]
fn render_long_term_memory_block_keeps_provenance_off_subject_surface() {
    let mut entry = test_entry(
        "ltm-1",
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai"],
        None,
        1,
        2,
    );
    entry.supporting_citations = vec![
        "transcript:chat-a#message=1".to_string(),
        "daily_note:2026-04-02.md".to_string(),
    ];
    entry.evidence_count = 2;
    entry.last_confirmed_at = Some(2);

    let block = render_long_term_memory_block_with_now(&[entry], 512, 2).unwrap();

    assert!(block.contains("I remember: 当前主模型是 OpenAI。"));
    assert!(!block.contains("evidence="));
    assert!(!block.contains("transcript:chat-a"));
}

#[test]
fn exact_slot_block_preserves_content_without_source_codes() {
    let slot = LongTermMemorySlot {
        scope: None,
        kind: LongTermMemoryKind::Fact,
        topic: "primary_llm".to_string(),
    };
    let mut entry = test_entry(
        slot.stable_id().as_deref().unwrap_or("ltm-1"),
        LongTermMemoryKind::Fact,
        "primary_llm",
        "当前主模型是 OpenAI。",
        vec!["openai"],
        Some("chat-a"),
        1,
        2,
    );
    entry.source_scope = LongTermMemorySourceScope::World;
    entry.source_revision = Some(3);
    entry.supporting_citations = vec!["transcript:chat-a#message=1".to_string()];
    let store = StubLongTermMemoryStore {
        recall_entries: vec![entry.clone()],
        list_entries: vec![entry],
    };

    let block = render_exact_long_term_memory_block(&store, &slot, 512).unwrap();

    assert!(block.contains("I remember: 当前主模型是 OpenAI。"));
    assert!(!block.contains("source_revision"));
    assert!(!block.contains("transcript:chat-a"));
}

#[test]
fn slot_lookup_returns_nearby_candidates_when_exact_slot_missing() {
    let store = StubLongTermMemoryStore {
        recall_entries: Vec::new(),
        list_entries: vec![
            test_entry(
                "ltm-1",
                LongTermMemoryKind::Project,
                "current_project_status",
                "Current project status is memory coordination.",
                vec!["project"],
                Some("chat-a"),
                10,
                20,
            ),
            test_entry(
                "ltm-2",
                LongTermMemoryKind::Task,
                "current_project_task",
                "Current task is continuity export.",
                vec!["task"],
                Some("chat-a"),
                10,
                30,
            ),
        ],
    };

    let lookup = lookup_long_term_memory_slot(
        &store,
        &LongTermMemorySlot {
            scope: None,
            kind: LongTermMemoryKind::Project,
            topic: "current_project".to_string(),
        },
        3,
    )
    .unwrap();

    assert!(lookup.entry.is_none());
    assert_eq!(lookup.nearby_candidates.len(), 2);
    assert_eq!(
        lookup.nearby_candidates[0].kind,
        LongTermMemoryKind::Project
    );
}

#[test]
fn canonicalize_long_term_memory_entry_defaults_evidence_fields() {
    let entry = canonicalize_long_term_memory_entry(LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: "ltm-1".to_string(),
        kind: LongTermMemoryKind::Fact,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        topic: "release_phase".to_string(),
        content: "Current phase is memory coordination.".to_string(),
        keywords: vec![],
        source_chat_id: None,
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::World,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance {
            source_authority: MemoryEvidenceAuthority::UserAsserted,
            semantic_judgment_source: None,
        },
        confidence: LongTermMemoryConfidence::Medium,
        freshness: LongTermMemoryFreshness::Dynamic,
        stale_hint: LongTermMemoryStaleHint::ReviewBeforeUse,
        supporting_citations: vec![
            " transcript:chat-a#message=3 ".to_string(),
            "transcript:chat-a#message=3".to_string(),
        ],
        canonical_entities: Vec::new(),
        evidence_count: 0,
        created_at: 10,
        updated_at: 10,
        observed_at: 12,
        last_confirmed_at: Some(0),
        source_revision: None,
        owner_revision: 1,
        last_used_at: 0,
    })
    .unwrap();

    assert_eq!(
        entry.supporting_citations,
        vec!["transcript:chat-a#message=3"]
    );
    assert_eq!(entry.evidence_count, 1);
    assert_eq!(entry.last_confirmed_at, None);
}

#[test]
fn canonicalize_allows_human_confirmation_of_model_inferred_provenance() {
    let mut entry = long_term_memory_entry_from_draft(
        &LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            topic: "confirmed_inference".to_string(),
            content: "A human later confirmed this model-inferred fact.".to_string(),
            keywords: vec!["confirmed".to_string()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some("chat-1".to_string()),
            source_type: Some(LongTermMemorySourceType::Conversation),
            source_scope: Some(LongTermMemorySourceScope::User),
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ModelInferred),
            confidence: Some(LongTermMemoryConfidence::High),
            freshness: Some(LongTermMemoryFreshness::Stable),
            stale_hint: Some(LongTermMemoryStaleHint::None),
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(20),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        },
        "entry-confirmed-inference".to_string(),
        20,
    )
    .expect("model-inferred entry");
    entry.last_confirmed_at = Some(21);

    let canonical = canonicalize_long_term_memory_entry(entry)
        .expect("confirmation authority must not be inferred from provenance");
    assert_eq!(canonical.last_confirmed_at, Some(21));
    assert_eq!(
        canonical.provenance.source_authority,
        MemoryEvidenceAuthority::ModelInferred
    );
}

#[test]
fn withdrawing_any_transcript_from_visual_owner_redacts_whole_fact() {
    let mut entry = test_entry(
        "visual-fact",
        LongTermMemoryKind::Fact,
        "red_dress",
        "The current user wore a red dress.",
        vec!["red", "dress"],
        Some("chat-1"),
        10,
        10,
    );
    entry.transcript_sources = vec![crate::memory::TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: "space-1".into(),
        channel_id: "local".into(),
        conversation_id: "chat-1".into(),
        turn_id: "turn-1".into(),
        message_id: None,
        subject_id: Some("soul-1".into()),
        authority: None,
    }];
    entry.perception_sources = vec![crate::memory::PerceptionEpisodeSourceRef {
        memory_space_id: "space-1".into(),
        subject_id: "soul-1".into(),
        relationship_id: None,
        source: crate::memory::PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-1".into(),
            device_id: Some("device-1".into()),
            source_id: "camera-1".into(),
            source_generation: 1,
        },
        revoke_epoch: 1,
        episode_id: "episode-1".into(),
        content_digest: format!("sha256:{}", "a".repeat(64)),
    }];
    let projected = entry.project_transcript_evidence(|_| false);
    assert!(projected.content.is_empty());
    assert!(projected.topic.is_empty());
    assert!(projected.keywords.is_empty());
    assert!(projected.canonical_entities.is_empty());
    assert!(projected.supporting_citations.is_empty());
    assert_eq!(projected.perception_sources, entry.perception_sources);
    assert!(LongTermMemoryQuery::default()
        .filter_sort_all_entries(vec![projected], 11)
        .is_empty());
    entry.transcript_sources.clear();
    let direct = entry.project_transcript_evidence(|_| false);
    assert_eq!(direct.content, entry.content);
    assert_eq!(direct.topic, entry.topic);
}

#[test]
fn recall_score_prefers_same_chat_and_recent_updates_after_match() {
    let base = test_entry(
        "ltm-1",
        LongTermMemoryKind::Project,
        "current_project",
        "Current project is Beetle long-term memory.",
        vec!["beetle", "memory"],
        Some("chat-a"),
        10,
        90,
    );
    let mut older = base.clone();
    older.source_chat_id = Some("chat-b".to_string());
    older.updated_at = 10;

    let preferred = score_long_term_memory_recall("memory project", Some("chat-a"), 100, &base);
    let fallback = score_long_term_memory_recall("memory project", Some("chat-a"), 100, &older);
    assert!(preferred > fallback);
}

#[test]
fn fallback_recall_candidates_are_query_scored_before_recency() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-direct",
            LongTermMemoryKind::Fact,
            "release_general",
            "Release memory is available.",
            vec!["release"],
            Some("chat-a"),
            30,
            30,
        )],
        list_entries: vec![
            test_entry(
                "ltm-recent-unrelated",
                LongTermMemoryKind::Fact,
                "release_recent_unrelated",
                "Release note mentions packaging only.",
                vec!["release"],
                Some("chat-a"),
                100,
                100,
            ),
            test_entry(
                "ltm-older-matching",
                LongTermMemoryKind::Fact,
                "release_manifest_exception",
                "The release manifest exception belongs to the Acme rollout.",
                vec!["release", "manifest", "exception", "acme"],
                Some("chat-a"),
                20,
                20,
            ),
        ],
    };

    let selection = select_long_term_recall_entries(
        &store,
        "chat-a",
        "manifest exception acme",
        None,
        &[],
        MemoryProfile::Standard,
    );

    let matching_index = selection
        .candidates
        .iter()
        .position(|entry| entry.id == "ltm-older-matching")
        .expect("matching fallback candidate");
    let unrelated_index = selection
        .candidates
        .iter()
        .position(|entry| entry.id == "ltm-recent-unrelated")
        .expect("unrelated fallback candidate");
    assert!(
        matching_index < unrelated_index,
        "query-matching fallback should outrank recent unrelated fallback: {:?}",
        selection
            .candidates
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn hybrid_source_recall_scores_entity_time_evidence_and_source_authority() {
    let mut targeted = test_entry(
        "ltm-targeted",
        LongTermMemoryKind::Fact,
        "release_target_acme",
        "The Acme release target was confirmed on 2026-06-20 for session_1.",
        vec!["acme", "release", "2026-06-20", "session_1"],
        Some("chat-a"),
        20,
        20,
    );
    targeted.supporting_citations = vec![
        "external_eval:D1:12".to_string(),
        "session_1#turn=12".to_string(),
    ];
    targeted.evidence_count = 2;

    let mut stale_unrelated = test_entry(
        "ltm-recent-weak",
        LongTermMemoryKind::Fact,
        "release_note_recent",
        "A release note was edited recently, but it does not mention the target.",
        vec!["release"],
        Some("chat-a"),
        100,
        100,
    );
    stale_unrelated.supporting_citations = vec!["scratchpad:recent".to_string()];
    stale_unrelated.evidence_count = 1;

    let query = "What was the Acme release target on 2026-06-20 in session_1?";
    let targeted_score =
        score_long_term_memory_recall_breakdown(query, Some("chat-a"), 200, &targeted);
    let weak_score =
        score_long_term_memory_recall_breakdown(query, Some("chat-a"), 200, &stale_unrelated);

    assert!(targeted_score.entity_anchor_score > 0);
    assert!(targeted_score.temporal_anchor_score > 0);
    assert!(targeted_score.evidence_quality_score > weak_score.evidence_quality_score);
    assert!(targeted_score.source_authority_score > weak_score.source_authority_score);
    assert!(targeted_score.total_score > weak_score.total_score);
    assert!(targeted_score
        .reason_fragments
        .iter()
        .any(|reason| reason == "entity anchor"));
    assert!(targeted_score
        .reason_fragments
        .iter()
        .any(|reason| reason == "temporal anchor"));
}

#[test]
fn source_authority_recognizes_archive_locator_citations() {
    assert_eq!(
        long_term_citation_authority_score("daily_note:2026-06-20.md"),
        long_term_citation_authority_score("transcript:chat-a#message=1")
    );
    assert_eq!(
        long_term_citation_authority_score("turn_log:chat-a#turn=12"),
        long_term_citation_authority_score("transcript:chat-a#message=1")
    );
}

#[test]
fn governance_prunes_stale_task_entries() {
    let mut entries = vec![
        test_entry(
            "ltm-task",
            LongTermMemoryKind::Task,
            "current_task",
            "Continue old task",
            vec![],
            None,
            1,
            1,
        ),
        test_entry(
            "ltm-pref",
            LongTermMemoryKind::Preference,
            "response_style",
            "Prefer direct answers",
            vec![],
            None,
            1,
            1,
        ),
    ];

    assert!(govern_long_term_memory_entries(
        &mut entries,
        LONG_TERM_MEMORY_TASK_TTL_SECS + 2
    ));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "ltm-pref");
}

#[test]
fn governance_keeps_newest_entries_within_kind_budget() {
    let mut entries = Vec::new();
    for idx in 0..14u64 {
        entries.push(test_entry(
            &format!("ltm-task-{idx}"),
            LongTermMemoryKind::Task,
            &format!("task_{idx}"),
            &format!("Task {idx}"),
            vec![],
            None,
            idx,
            idx,
        ));
    }

    assert!(govern_long_term_memory_entries(&mut entries, 0));
    assert_eq!(entries.len(), 12);
    assert_eq!(entries[0].id, "ltm-task-13");
    assert_eq!(entries[11].id, "ltm-task-2");
}

#[test]
fn recall_block_uses_fallback_and_deduplicates_entries() {
    let store = StubLongTermMemoryStore {
        recall_entries: vec![test_entry(
            "ltm-task",
            LongTermMemoryKind::Task,
            "current_focus",
            "Continue memory redesign",
            vec!["memory"],
            Some("chat-1"),
            1,
            10,
        )],
        list_entries: vec![
            test_entry(
                "ltm-task",
                LongTermMemoryKind::Task,
                "current_focus",
                "Continue memory redesign",
                vec!["memory"],
                Some("chat-1"),
                1,
                10,
            ),
            test_entry(
                "ltm-project",
                LongTermMemoryKind::Project,
                "platform_memory",
                "Shared memory policy stays aligned.",
                vec!["memory", "platform"],
                Some("chat-1"),
                2,
                9,
            ),
            test_entry(
                "ltm-pref",
                LongTermMemoryKind::Preference,
                "response_style",
                "User prefers direct technical answers.",
                vec!["direct"],
                None,
                3,
                8,
            ),
        ],
    };

    let block = recall_long_term_memory_block(
        &store,
        "chat-1",
        "继续",
        Some("当前重点是长期记忆和 agent loop"),
        &[
            SessionMessage::synthetic(
                "assistant".to_string(),
                "我们正在做长期记忆收口".to_string(),
            ),
            SessionMessage::synthetic("user".to_string(), "继续按这个方向推进".to_string()),
        ],
        4096,
        MemoryProfile::Standard,
    )
    .expect("rendered long-term memory block");

    assert_eq!(block.matches("Continue memory redesign").count(), 1);
    assert!(block.contains("I remember: Continue memory redesign"));
    assert!(block.contains("Shared memory policy stays aligned."));
    assert!(block.contains("User prefers direct technical answers."));
    assert!(!block.contains("[task:current_focus]"));
}

#[test]
fn recall_query_uses_summary_and_recent_grounding_for_weak_queries() {
    let query = memory_policy(MemoryProfile::Standard)
        .long_term_recall
        .build_recall_query(
            "继续",
            Some("当前重点是长期记忆和 agent loop"),
            &[SessionMessage::synthetic(
                "assistant".to_string(),
                "上一轮重点是 Linux 侧长期记忆".to_string(),
            )],
        );
    assert!(query.contains("继续"));
    assert!(query.contains("长期记忆"));
    assert!(query.contains("Linux 侧长期记忆"));
}

#[test]
fn recall_block_prefers_same_chat_active_context_over_other_chat_projects() {
    let now = crate::util::current_unix_secs();
    let store = StubLongTermMemoryStore {
        recall_entries: vec![
            test_entry(
                "ltm-other-project",
                LongTermMemoryKind::Project,
                "other_project",
                "Other chat project with strong memory keywords.",
                vec!["memory", "linux"],
                Some("chat-2"),
                1,
                now,
            ),
            test_entry(
                "ltm-current-task",
                LongTermMemoryKind::Task,
                "current_focus",
                "Current chat is closing the memory pipeline before shipping the release.",
                vec!["memory", "pipeline"],
                Some("chat-1"),
                2,
                now.saturating_sub(1),
            ),
            test_entry(
                "ltm-pref",
                LongTermMemoryKind::Preference,
                "response_style",
                "User prefers direct technical answers.",
                vec!["direct"],
                None,
                3,
                now.saturating_sub(2),
            ),
        ],
        ..Default::default()
    };

    let block = recall_long_term_memory_block(
        &store,
        "chat-1",
        "memory",
        Some("当前重点是 memory pipeline"),
        &[SessionMessage::synthetic(
            "user".to_string(),
            "继续把 memory pipeline 收掉".to_string(),
        )],
        140,
        MemoryProfile::Standard,
    )
    .expect("rendered block");

    assert!(
        block.contains("Current chat is closing the memory pipeline before shipping the release.")
    );
    assert!(!block.contains("Other chat project with strong memory keywords."));
}

#[test]
fn select_entries_prefers_diversity_first() {
    let candidates = vec![
        test_entry(
            "ltm-1",
            LongTermMemoryKind::Task,
            "current_focus",
            "Continue memory redesign",
            vec![],
            Some("chat-1"),
            1,
            10,
        ),
        test_entry(
            "ltm-2",
            LongTermMemoryKind::Task,
            "next_task",
            "Integrate prompt-guided runtime",
            vec![],
            Some("chat-1"),
            2,
            9,
        ),
        test_entry(
            "ltm-3",
            LongTermMemoryKind::Preference,
            "response_style",
            "User prefers direct technical answers.",
            vec![],
            None,
            3,
            8,
        ),
    ];

    let selected = memory_policy(MemoryProfile::Standard)
        .long_term_recall
        .select_entries(candidates, 2);
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].topic, "current_focus");
    assert_eq!(selected[1].topic, "response_style");
}

#[test]
fn rendered_long_term_visual_lineage_excludes_budget_dropped_owner() {
    let source = super::super::PerceptionEpisodeSourceRef {
        memory_space_id: "space".into(),
        subject_id: "soul".into(),
        relationship_id: None,
        source: super::super::PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host".into(),
            device_id: Some("device".into()),
            source_id: "eye".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "episode".into(),
        content_digest: format!("sha256:{}", "a".repeat(64)),
    };
    let mut first = test_entry(
        "first",
        LongTermMemoryKind::Fact,
        "first",
        "I saw this stable first visual fact",
        vec![],
        None,
        1,
        1,
    );
    first.perception_sources.push(source.clone());
    let mut second = test_entry(
        "second",
        LongTermMemoryKind::Fact,
        "second",
        "second visual fact",
        vec![],
        None,
        1,
        1,
    );
    second.perception_sources.push(source);
    let exact_first_len = render_long_term_memory_line(&first, 1).len();
    let block =
        render_long_term_memory_block_with_lineage(&[first.clone(), second], exact_first_len, 1)
            .unwrap();
    assert_eq!(block.visual_lineage.len(), 1);
    assert_eq!(block.visual_lineage[0].owner_id, first.id);
    assert_eq!(block.visual_lineage[0].owner_revision, first.owner_revision);
}

#[test]
fn filter_and_rank_long_term_entries_handles_edge_cases_and_staleness() {
    let mut punct_entry = test_entry(
        "punct",
        LongTermMemoryKind::Fact,
        "symbols",
        "unrelated coffee notes",
        vec!["--", "??"],
        Some("chat-a"),
        1_000,
        10,
    );
    punct_entry.keywords.push("c++".to_string());

    let cjk_entry = test_entry(
        "tea",
        LongTermMemoryKind::Preference,
        "饮品",
        "下午喜欢喝乌龙茶",
        vec!["茶"],
        Some("chat-a"),
        1_000,
        20,
    );
    let fresh_entry = test_entry(
        "fresh",
        LongTermMemoryKind::Task,
        "deploy checklist",
        "deploy checklist for alpha release",
        vec!["deploy"],
        Some("chat-a"),
        2_000_000_000,
        2_000_000_000,
    );
    let mut stale_entry = test_entry(
        "stale",
        LongTermMemoryKind::Task,
        "deploy checklist",
        "deploy checklist for alpha release",
        vec!["deploy", "alpha"],
        Some("chat-a"),
        100,
        100,
    );
    stale_entry.freshness = LongTermMemoryFreshness::Volatile;
    stale_entry.stale_hint = LongTermMemoryStaleHint::ReviewBeforeUse;

    // Punctuation-only keyword must not match unrelated queries.
    let ranked = filter_and_rank_long_term_entries(
        vec![punct_entry.clone()],
        "deployment alpha",
        Some("chat-a"),
        2_000_000_000,
        None,
    );
    assert!(ranked.is_empty(), "expected no match, got {ranked:?}");

    // Single-character CJK query must match rather than silently returning empty.
    let cjk_hits = filter_and_rank_long_term_entries(
        vec![punct_entry.clone(), cjk_entry.clone()],
        "茶",
        Some("chat-a"),
        2_000_000_000,
        Some(4),
    );
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].id, "tea");

    // limit == Some(0) short-circuits cleanly.
    assert!(filter_and_rank_long_term_entries(
        vec![cjk_entry.clone()],
        "茶",
        Some("chat-a"),
        2_000_000_000,
        Some(0),
    )
    .is_empty());

    // Fresh relevant entry must outrank stale entry even when stale has extra keyword overlap.
    assert!(
        score_long_term_memory_query_match(
            "deploy alpha",
            Some("chat-a"),
            2_000_000_000,
            &stale_entry
        )
        .0 > score_long_term_memory_query_match(
            "deploy alpha",
            Some("chat-a"),
            2_000_000_000,
            &fresh_entry
        )
        .0
    );
    let freshness_ranked = filter_and_rank_long_term_entries(
        vec![stale_entry, fresh_entry],
        "deploy alpha",
        Some("chat-a"),
        2_000_000_000,
        None,
    );
    assert_eq!(freshness_ranked[0].id, "fresh");

    // Empty query with source_chat_id == None sorts deterministically by recency then id.
    let mut a = test_entry(
        "b",
        LongTermMemoryKind::Fact,
        "t",
        "c",
        vec![],
        None,
        50,
        50,
    );
    a.source_chat_id = None;
    let b = test_entry(
        "a",
        LongTermMemoryKind::Fact,
        "t",
        "c",
        vec![],
        Some("chat-x"),
        50,
        50,
    );
    let empty_ranked = filter_and_rank_long_term_entries(vec![a, b], "", None, 100, None);
    assert_eq!(
        empty_ranked
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}

#[test]
fn subject_intersection_and_narrowing_include_unregistered_future_members() {
    use MemorySubjectVisibilityPolicy::*;
    let mut policies = vec![AllSubjects];
    for mask in 1..8 {
        let ids: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, id)| id.to_owned())
            .collect();
        policies.push(OnlySubjects(ids.clone()));
        policies.push(HiddenFromSubjects(ids));
    }
    let allows = |policy: &MemorySubjectVisibilityPolicy, id: &str| {
        policy.decision_for_subject(id).unwrap()
            == crate::memory::MemorySubjectVisibilityDecision::Allowed
    };
    let domain = ["a", "b", "c", "future"];
    for prior in &policies {
        for new in &policies {
            let expected = domain
                .iter()
                .all(|id| !allows(new, id) || allows(prior, id));
            assert_eq!(new.is_narrowing_of(prior), expected, "{prior:?} -> {new:?}");
            let intersection = prior.intersection(new);
            assert_eq!(intersection, new.intersection(prior));
            for id in domain {
                assert_eq!(
                    intersection.as_ref().is_some_and(|p| allows(p, id)),
                    allows(prior, id) && allows(new, id)
                );
            }
        }
    }
}

#[test]
fn chat_restrictions_survive_reinforcement_correction_and_scope_changes() {
    let mut draft = test_draft(
        LongTermMemoryKind::Task,
        "chat",
        "Only this chat",
        vec![],
        Some("origin"),
    );
    draft.source_scope = Some(LongTermMemorySourceScope::Chat);
    let LongTermMemoryEntryPlan::Created(entry) =
        plan_long_term_memory_upsert(None, &draft, 1, None)
    else {
        panic!("missing owner")
    };
    let denied = LongTermMemoryEntryPlan::Rejected(
        LongTermMemoryEntryRejection::SubjectVisibilityTransitionRequiresControl,
    );
    for scope in [
        LongTermMemorySourceScope::User,
        LongTermMemorySourceScope::World,
    ] {
        assert_eq!(
            plan_long_term_memory_owner_mutation(
                &entry,
                &LongTermMemoryOwnerMutation::ChangeScope {
                    source_scope: scope,
                    subject_visibility: entry.subject_visibility.clone()
                },
                2
            ),
            denied
        );
    }
    draft.source_chat_id = Some("other".into());
    assert_eq!(
        plan_long_term_memory_upsert(Some(&entry), &draft, 2, None),
        denied
    );
    assert_eq!(
        plan_long_term_memory_owner_mutation(
            &entry,
            &LongTermMemoryOwnerMutation::Correct(Box::new(draft.clone())),
            2
        ),
        denied
    );
    draft.source_chat_id = None;
    assert_eq!(
        plan_long_term_memory_upsert(None, &draft, 2, None),
        LongTermMemoryEntryPlan::Rejected(LongTermMemoryEntryRejection::InvalidDraft)
    );
}

#[test]
fn single_char_cjk_query_preserves_multi_turn_anchor_and_gates_rerank_zero_hits() {
    let policy = super::super::profile::shared_long_term_governance_policy();
    let recent = vec![
        SessionMessage::synthetic("user", "昨天聊了好多部署流水线和监控告警的细节。"),
        SessionMessage::synthetic("assistant", "好的，我记住了部署流水线相关细节。"),
    ];
    // Single-char CJK query must not be drowned by conversation history.
    assert_eq!(
        policy.build_recall_query("猫", Some("历史摘要：服务器监控和磁盘容量"), &recent),
        "猫"
    );
    assert_eq!(policy.build_recall_query(" 茶 ", None, &recent), "茶");

    let cat_entry = test_entry(
        "cat",
        LongTermMemoryKind::Fact,
        "宠物/猫",
        "家里养了一只叫咪咪的橘猫。",
        vec!["橘猫"],
        Some("chat-a"),
        100,
        100,
    );
    let unrelated_entry = test_entry(
        "deploy",
        LongTermMemoryKind::Project,
        "ops/deploy",
        "Kubernetes deployment uses helm charts and prometheus alerts.",
        vec!["helm", "a"],
        Some("chat-a"),
        100,
        100,
    );

    let hit = super::recall_rendering::score_long_term_memory_recall_breakdown(
        "猫",
        Some("chat-a"),
        200,
        &cat_entry,
    );
    assert!(hit.total_score > 0 && (hit.lexical_score > 0 || hit.keyword_score > 0));

    // Unrelated entry must receive exact zero breakdown (no evidence quality overtake).
    let miss = super::recall_rendering::score_long_term_memory_recall_breakdown(
        "猫",
        Some("chat-a"),
        200,
        &unrelated_entry,
    );
    assert_eq!(miss.total_score, 0);
    assert_eq!(miss.evidence_quality_score, 0);

    // Single-char ASCII and empty string must return zero.
    assert_eq!(
        super::recall_rendering::score_long_term_memory_recall_breakdown(
            "a",
            Some("chat-a"),
            200,
            &unrelated_entry,
        )
        .total_score,
        0
    );
    assert_eq!(
        super::recall_rendering::score_long_term_memory_recall_breakdown(
            "",
            Some("chat-a"),
            200,
            &cat_entry,
        )
        .total_score,
        0
    );
}
