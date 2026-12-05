use super::*;
use std::process::Command;

#[path = "query_trace.rs"]
mod trace;

#[path = "retired_pages.rs"]
mod retired_pages;

#[test]
fn production_all_hidden_conversation_projects_without_reading_transcript_pages() {
    const NAME: &str =
        "query_cost::production_all_hidden_conversation_projects_without_reading_transcript_pages";
    const FLAG: &str = "BM_TEST_HIDDEN_TRANSCRIPT_CHILD";
    if std::env::var_os(FLAG).is_none() {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(FLAG, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let fixture = Fixture::create();
    let path = fixture.db();
    let writer = open(&path, Some("hidden"));
    commit_private_prefix(&writer, 129);
    drop(writer);
    trace::install();
    let runtime = open(&path, Some("hidden"));
    let (hidden, empty_reads) = trace::observe(|| project(&runtime, 8));
    assert!(hidden.provider_payload().recent_messages().is_empty());
    assert!(empty_reads.read_rows > 0);
    assert_eq!(
        (
            empty_reads.transcript_page_selects,
            empty_reads.transcript_owner_selects
        ),
        (0, 0),
        "all-private conversation: {empty_reads:?}"
    );
    let visible = turn(&runtime, "hidden", 129);
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: visible,
            host_refs: vec![],
        })
        .unwrap();
    let (shown, source_reads) = trace::observe(|| project(&runtime, 8));
    assert_eq!(shown.provider_payload().recent_messages().len(), 2);
    assert!(
        source_reads.transcript_page_selects > 0 && source_reads.transcript_owner_selects > 0,
        "{source_reads:?}"
    );

    // Both stores end on a page with one private turn and one public turn.
    // The extra complete private pages in the long store must cost no body reads.
    let short_fixture = Fixture::create();
    let writer = open(&short_fixture.db(), Some("hidden"));
    commit_private_prefix(&writer, 1);
    drop(writer);
    let short = open(&short_fixture.db(), Some("hidden"));
    assert!(project(&short, 8)
        .provider_payload()
        .recent_messages()
        .is_empty());
    short
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: turn(&short, "hidden", 129),
            host_refs: vec![],
        })
        .unwrap();
    let (short_shown, short_reads) = trace::observe(|| project(&short, 8));
    assert_eq!(short_shown.provider_payload().recent_messages().len(), 2);
    assert_eq!(
        source_reads.transcript_page_selects,
        short_reads.transcript_page_selects
    );
    assert_eq!(
        source_reads.transcript_owner_selects,
        short_reads.transcript_owner_selects
    );
}

fn commit_private_prefix(runtime: &MemoryRuntime, turns: usize) {
    for ordinal in 0..turns {
        let mut input = turn(runtime, "hidden", ordinal);
        input.input_messages = vec![TranscriptInputMessage::new(
            "user",
            "private capture",
            MemoryEvidenceAuthority::PrivateGardenInternal,
        )];
        input.assistant_messages.clear();
        input.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: input,
                host_refs: vec![],
            })
            .unwrap();
    }
}
