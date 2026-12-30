#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

required_files=(
  "dev-docs/specs/transcript/conversation-transcript-substrate-plan.md"
  "dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md"
  "dev-docs/README.md"
  "docs/en/api.md"
  "docs/zh-CN/api.md"
  "docs/en/replay-and-archive.md"
  "docs/zh-CN/replay-and-archive.md"
  "docs/en/README.md"
  "docs/zh-CN/README.md"
)

for file in "${required_files[@]}"; do
  if [[ ! -s "$file" ]]; then
    echo "missing transcript substrate release-surface file: $file" >&2
    exit 1
  fi
done

require_fixed() {
  local needle="$1"
  shift
  if ! rg -F -q "$needle" "$@"; then
    echo "missing required transcript substrate term: $needle" >&2
    printf '  files: %s\n' "$*" >&2
    exit 1
  fi
}

require_regex() {
  local needle="$1"
  shift
  if ! rg -q "$needle" "$@"; then
    echo "missing required transcript substrate pattern: $needle" >&2
    printf '  files: %s\n' "$*" >&2
    exit 1
  fi
}

require_fixed "conversation-transcript-substrate-plan.md" dev-docs/README.md
require_fixed "conversation-transcript-governance-hardening-plan.md" dev-docs/README.md dev-docs/specs/transcript/conversation-transcript-substrate-plan.md
require_fixed "release-surface docs" dev-docs/README.md dev-docs/specs/transcript/conversation-transcript-substrate-plan.md
require_fixed "Memory Evidence System" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "host-ref visibility" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "redaction report" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "derived refs" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "lifecycle impact" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "Conversation Transcript Substrate" docs/en/README.md docs/zh-CN/README.md docs/en/api.md docs/zh-CN/api.md
require_fixed "ConversationKey" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_fixed "HostOpaqueRef" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_fixed "RedactedTranscriptSlice" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "TranscriptRedactionReportItem" docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "TranscriptEvidenceRef" docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "DerivedMemoryRef" docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "TranscriptTurnPage" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "TranscriptQueryCursor" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "TranscriptRepairReport" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "HostRefLabel" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/core/tests/conversation_transcript_contract.rs
require_fixed "MissingSourceMessage" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/store-contract-tests/tests/conversation_transcript_store_contract.rs
require_fixed "next_cursor" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "has_more" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "lifecycle_request_without_affected_turns_reports_noop" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "host_ref_label_is_redacted_for_non_owner_views" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/core/tests/conversation_transcript_contract.rs
require_fixed "transcript_replay_export_page_requests_are_public" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/public_surface.rs
require_fixed "desktop_profiles_can_read_host_ui_transcript_without_debug_replay" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "transcript_replay" dev-docs/archive/completed-plans/sdk-profile-contract-plan.md crates/sdk/src/capability.rs crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/capability_catalog.rs
require_fixed "conversation_transcript_derived_ref" crates/sdk/src/storage/schema.rs crates/sdk/src/runtime crates/store-contract-tests/tests/conversation_transcript_store_contract.rs
require_fixed "TranscriptBackedSessionStore" crates/sdk/src/runtime.rs crates/sdk/src/runtime dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "with_conversation_id" crates/sdk/src/runtime.rs crates/sdk/src/runtime docs/en/api.md docs/zh-CN/api.md
require_fixed "SoulCandidateHandoff" crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "redacted_host_refs" crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/core/tests/conversation_transcript_contract.rs
require_fixed "transcript_commit" crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "TranscriptLifecycleRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "MemoryTranscriptCommitRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "MemoryTranscriptReplayRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "MemoryConversationListRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/src/lib.rs
require_fixed "list_conversations" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "MemoryTranscriptTimelineRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/src/lib.rs
require_fixed "query_transcript_timeline" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "MemoryTranscriptSearchRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/src/lib.rs
require_fixed "search_transcripts" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "MemoryTranscriptActivityRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/src/lib.rs
require_fixed "query_transcript_activity" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "TranscriptTimelineAnchor" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
require_fixed "TranscriptUtcRange" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/lib.rs
# Historical substrate/release documents may retain their original v4/v11/v12
# evidence. Current implementation truth must come from its exact code owner,
# never an OR-match against one of those historical documents.
require_fixed "beetle-memory.platform.capability.v8" crates/sdk/src/capability_snapshot.rs
require_fixed "transcript_search" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/capability.rs crates/sdk/src/capability_snapshot.rs
require_fixed "transcript_activity" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md crates/sdk/src/capability.rs crates/sdk/src/capability_snapshot.rs
require_fixed "beetle_memory_store_schema_v11" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md
require_fixed 'pub const STORE_SCHEMA_ID: &str = "beetle_memory_store_schema";' crates/sdk/src/storage/schema.rs
require_fixed 'schema_version: STORE_SCHEMA_VERSION' crates/sdk/src/storage/types.rs crates/sdk/src/storage/sqlite/mod.rs
require_fixed "CanonicalTurnAppendIntent" crates/core/src/memory/transcript.rs crates/core/src/memory/transcript
require_fixed "append_canonical_turn_intent" crates/core/src/memory/turn_commit.rs
require_fixed "append_canonical_turn_intent" crates/sdk/src/runtime/scoped_adapters/transcript_store_adapter.rs
require_fixed "validate_canonical_intake" crates/core/src/memory/transcript.rs crates/core/src/memory/transcript
require_fixed "validate_header" crates/sdk/src/runtime/transcript_store
require_fixed "canonical_existing_turn_rejects_divergent_payload_without_mutation" crates/core/tests/conversation_transcript_contract.rs
require_fixed "canonical_atomic_admission_rejection_leaves_session_and_transcript_unchanged" crates/core/tests/conversation_transcript_contract.rs
require_fixed "MemoryTranscriptLifecycleRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "MemoryTranscriptExportRequest" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "MemoryTranscriptRepairRequest" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/ops crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/src/lib.rs
require_fixed "MemoryRuntime::finalize_turn" docs/en/api.md docs/zh-CN/api.md
require_fixed "memory_space_id + channel_id + conversation_id" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md
require_fixed "HostUi" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_fixed "ModelContext" dev-docs/specs/transcript/conversation-transcript-substrate-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_regex "chat_id.*legacy|legacy.*chat_id" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_regex "current|当前|follow-up|后续" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_regex "not .*task system|不是宿主任务系统" docs/en/api.md docs/zh-CN/api.md
require_regex "fail closed|fail closed" docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_regex "affected_turns=0.*changed=false|changed=false.*affected_turns=0" docs/en/api.md docs/zh-CN/api.md

require_fixed "long_term_extraction_records_transcript_derived_ref_for_lifecycle_impact" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "automatic_post_turn_extraction_records_transcript_derived_ref_for_lifecycle_impact" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "candidate_write_records_only_second_stage_accepted_derived_refs" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "for source in &entry.transcript_sources" crates/sdk/src/runtime/governed_indexes.rs
require_fixed "candidate_derived_memory_ref_mutation" crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "SessionMessageRecord" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/core/src/memory/mod.rs crates/core/src/memory/archive_search/live_sources.rs
require_fixed "transcript_ref" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/core/src/memory/mod.rs crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "live_archive_transcript_hit_preserves_structured_transcript_evidence_ref" crates/core/src/memory/archive_search/tests.rs
require_fixed "private_garden_self_work_records_private_garden_derived_refs_without_raw_content" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "plan_private_garden_derived_memory_ref_mutations" crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "lifecycle_report_sanitizes_host_refs_for_operator_view" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "host_ref_redactions" docs/en/api.md docs/zh-CN/api.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "filter_host_refs_for_transcript_view" crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/runtime.rs crates/sdk/src/runtime
require_fixed "recall_inspect_and_maintenance_do_not_fallback_to_session_shadow_after_transcript_mask" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "transcript_backed_projection_honors_recent_message_limit" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "fresh_runtime_does_not_fallback_to_session_shadow_after_transcript_mask" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "fresh_runtime_does_not_fallback_to_session_shadow_after_transcript_raw_delete" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "import_rejects_tampered_transcript_alias_before_runtime_projection" crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "conversation_transcript_key_unavailable" crates/sdk/src/runtime/transcript_session.rs
require_fixed "conversation_transcript_alias" docs/en/api.md docs/zh-CN/api.md crates/sdk/src/storage/schema.rs crates/sdk/src/runtime crates/store-contract-tests/tests/conversation_transcript_store_contract.rs crates/sdk/src/lib.rs
require_fixed "conversation_transcript_derived_ref" docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/sdk/src/lib.rs crates/sdk/tests/conversation_transcript_runtime_contract.rs
require_fixed "transcript_governance_budget_is_profile_owned" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md
require_fixed "TranscriptGovernanceBudget" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/budget.rs crates/sdk/src/lib.rs
require_fixed "profile_budget_applied" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md crates/core/src/memory/transcript.rs crates/core/src/memory/transcript crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/runtime_budget_contract.rs
require_fixed "transcript_report_budgets_limit_derived_refs_and_repair_issues" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/runtime_budget_contract.rs
require_fixed "transcript_replay_budget_limits_visible_host_refs_and_redaction_items" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md crates/sdk/tests/runtime_budget_contract.rs
require_fixed "repair_transcript" docs/en/api.md docs/zh-CN/api.md crates/sdk/src/runtime.rs crates/sdk/src/runtime crates/sdk/tests/runtime_budget_contract.rs
require_fixed "orphan derived ref" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_fixed "corrupt transcript record" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md
require_fixed "corrupt transcript records" docs/zh-CN/replay-and-archive.md
require_fixed "mismatched source key" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md
require_fixed "mismatched source keys" docs/zh-CN/replay-and-archive.md
require_fixed "duplicate sequence/cursor" dev-docs/specs/transcript/conversation-transcript-governance-hardening-plan.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md

host_product_forbidden_pattern="TaskRoomProjection|HumanGate|ClarificationRequest|Clarification UI|RoleKey|CEO|BOSS|Task\\.status|TaskRecord|联系人 TAB|任务详情|灰色推理块|runtime progress|runtime progress card|evidence card|capability card|capability proposal"

if rg -n "$host_product_forbidden_pattern" \
  docs/en docs/zh-CN | rg -v "不|不得|not|forbidden|禁区"; then
  echo "public docs appear to expose host/product task semantics" >&2
  exit 1
fi

if rg -n "$host_product_forbidden_pattern" \
  crates/core/src crates/sdk/src; then
  echo "core/sdk/store appear to expose host/product task semantics" >&2
  exit 1
fi

if rg -n "production-ready transcript|transcript.*release-ready|transcript.*ready-to-ship" \
  docs/en docs/zh-CN dev-docs/specs/transcript/conversation-transcript-substrate-plan.md; then
  echo "docs appear to over-claim transcript implementation status" >&2
  exit 1
fi

require_fixed "unified-conversation-transcript-architecture-plan.md" dev-docs/README.md
require_fixed "v33-physical-single-transcript-source-plan.md" dev-docs/README.md
require_fixed "pub const STORE_SCHEMA_VERSION: u32 = 37;" crates/sdk/src/storage/schema.rs
require_fixed "create_conversation" crates/sdk/src/runtime/unified_transcript.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "begin_turn" crates/sdk/src/runtime/unified_transcript.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "append_turn_items" crates/sdk/src/runtime/unified_transcript.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "finish_turn" crates/sdk/src/runtime/unified_transcript.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "read_transcript_blob" crates/sdk/src/runtime/unified_transcript.rs docs/en/api.md docs/zh-CN/api.md docs/en/replay-and-archive.md docs/zh-CN/replay-and-archive.md
require_fixed "gateway_response_turn_map" crates/sdk/src/storage/schema.rs crates/sdk/src/runtime/transcript_store
require_fixed "/memory/conversations/create" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/conversations/update" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/turns/begin" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/turns/append" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/turns/finish" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/turns/milestone" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/turns/items" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "/memory/transcript/blobs/read" crates/http/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "command.begin_turn" crates/wss/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "command.read_transcript_blob" crates/wss/src/lib.rs docs/en/api.md docs/zh-CN/api.md
require_fixed "CONVERSATION_TRANSCRIPT_TURN_NAMESPACE" crates/sdk/src/storage/schema.rs
require_fixed "CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE" crates/sdk/src/storage/schema.rs

if rg -n "LegacyConversationTranscriptAlias|LegacyConversationTranscript" crates/sdk/src/storage; then
  echo "Store v37 storage must not reintroduce retired LegacyConversationTranscript shims" >&2
  exit 1
fi

if [[ -d crates/sdk/src/store_internal || -e crates/sdk/src/runtime/transcript_store/settlement_bridge.rs ]]; then
  echo "Store v37 must not retain retired store_internal or settlement_bridge.rs dual-write mirror" >&2
  exit 1
fi

if rg -n "'conversation_transcript'|transcript_turn_storage_key" \
  crates/sdk/src --glob '!*test*' --glob '!**/tests/**'; then
  echo "Store v37 production SDK code must not reference retired physical conversation_transcript SQL or transcript_turn_storage_key" >&2
  exit 1
fi

if rg -n "/memory/conversation/(create|update)|/memory/turn/(begin|append|finish|milestone)|/memory/transcript/(turn-items|blob|observations)\b|command\.conversation\.|command\.turn\.|command\.transcript\." \
  docs/en/api.md docs/zh-CN/api.md; then
  echo "docs/api.md contains nonexistent v32 HTTP/WSS routes" >&2
  exit 1
fi

if rg -n 'governed_tool\("memory_finalize_turn"' crates/mcp/src; then
  echo "bm-mcp must not expose direct turn mutation tool memory_finalize_turn" >&2
  exit 1
fi

bash -n "$0"

echo "OK: conversation transcript substrate release-surface docs gate passed"
