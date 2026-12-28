# Integration Guide

This guide describes the current `bm-sdk` source contract (workspace version `0.16.0`): first-person subject projection, cross-session working continuity, batch turn finalization, brief projection, visual perception, governed visual memory, governed learning recovery / cooperative yield, and embedded hardware SDK integration. Historical `v0.16.0` notes live in the [0.16.0 source release notes](release-notes-0.16.0.md); the current working-tree source upgrades persistence to **Store v37** (`STORE_SCHEMA_VERSION = 37`), rejecting Store v36 and earlier, including Store v21 from the tag, without automatic migration.

The historical 0.11.2 long-term control contract described in [API changes](api.md#runtime-operations) uses material v6 and control revision v4. The 0.12.0 source retains those contracts while changing transcript turn input and Store schema. The historical v0.10.0 tag remains unchanged.

## 1. Choose A Profile

Choose the profile that matches the deployment target and runtime role:

| Use case | Profile feature | `ProfileId` |
| --- | --- | --- |
| Beetle Memory macOS standalone desktop app | `profile-desktop-macos-standalone-memory` | `ProfileId::DesktopMacosStandaloneMemory` |
| Rust desktop host on macOS | `profile-desktop-macos-embedded-sdk` | `ProfileId::DesktopMacosEmbeddedSdk` |
| Rust desktop host on Windows | `profile-desktop-windows-embedded-sdk` | `ProfileId::DesktopWindowsEmbeddedSdk` |
| Rust desktop host on Linux | `profile-desktop-linux-embedded-sdk` | `ProfileId::DesktopLinuxEmbeddedSdk` |
| Embedded Linux board SDK host | `profile-linux-device-embedded-sdk` | `ProfileId::LinuxDeviceEmbeddedSdk` |
| Linux hardware device standalone runtime | `profile-linux-device-standalone-memory` | `ProfileId::LinuxDeviceStandaloneMemory` |
| Linux server memory gateway | `profile-server-linux-memory-gateway` | `ProfileId::ServerLinuxMemoryGateway` |
| ESP embedded SDK host | `profile-esp-embedded-sdk` | `ProfileId::EspEmbeddedSdk` |
| ESP standalone memory runtime | `profile-esp-standalone-memory` | `ProfileId::EspStandaloneMemory` |

## 2. Add Dependencies

From this repository:

```toml
[dependencies]
bm-sdk = { path = "crates/sdk", features = ["profile-desktop-macos-embedded-sdk"] }
```

Use the same source tag for every Beetle crate. Source release does not mean crates.io publication. Only after `v0.16.0` is published and verified by remote readback can an external SDK consumer use:

```toml
[dependencies]
bm-sdk = { version = "0.16.0", git = "https://github.com/Openbeetles/beetles-memory", tag = "v0.16.0", features = ["profile-desktop-macos-embedded-sdk"] }
```

Use exactly one profile feature for a build. Linux desktop, Linux device, and Linux server are distinct deployment targets; do not substitute one for another.

## 3. Open A Store

For tests and short-lived sessions:

```rust
use bm_sdk::{MemoryStoreHandle, ProfileId, StoreBackendConfig};

let profile = ProfileId::DesktopMacosEmbeddedSdk;
let store = MemoryStoreHandle::open(StoreBackendConfig::in_memory(profile)?)?;
```

For durable desktop, Linux device or server storage, pass an absolute SQLite database path.

```rust
let store = MemoryStoreHandle::open(StoreBackendConfig::sqlite(
    "/var/lib/beetle-memory/memory.sqlite3",
    ProfileId::ServerLinuxMemoryGateway,
)?)?;
```

`StoreBackendConfig::sqlite(path, profile)` defaults to native SQLite WAL (`SqliteJournalMode::Wal`, one serialized writer plus a concurrent read-only pool) with `fsync = true`. You can tune journaling, read concurrency, and durability via `with_sqlite_journal_mode`, `with_sqlite_reader_pool_size`, and `with_fsync`, or opt into `SqliteJournalMode::DeleteStrict` (`journal_mode=DELETE` plus `secure_delete=ON`) when strict single-file erasure is required.

Durable ESP firmware deployments (for example ESP-IDF LittleFS mounted at `/storage`) should use `StoreBackendConfig::embedded_persistent(root, profile)` together with a firmware resource probe; use `in_memory(profile)` only for volatile sessions or tests:

```rust
let store = MemoryStoreHandle::open_with_firmware_resource_probe(
    StoreBackendConfig::embedded_persistent("/storage/bm", ProfileId::EspEmbeddedSdk)?,
    firmware_probe,
)?;
```

## 4. Build The Runtime

```rust
use bm_sdk::{AgentSkillDirConfig, MemoryIdentity, MemoryRuntime, MemoryScope};

let runtime = MemoryRuntime::builder()
    .identity(MemoryIdentity::new("agent-main", "owner-default")?)
    .scope(MemoryScope::new("local", "chat-1")?)
    .store(store)
    .add_agent_skill_dir(AgentSkillDirConfig::read_only("./skills", "host-project"))
    .build()?;
```

`agent_id` identifies the agent instance. `owner_id` identifies the owner or tenant. Normal single-agent hosts do not pass `subject_id`: the SDK creates `space:<owner_id>` and the default `agent:<agent_id>` subject automatically, while hiding the `system_governor` / `human_user` / relationship graph details. Only advanced multi-subject hosts configure a custom subject registry, relationship graph, or mounted subject. `channel` and `chat_id` define the default memory scope for runtime operations.

`add_agent_skill_dir` is optional and read-only. The host still owns standard Agent Skill add/edit/import/delete/execute flows; Beetle Memory only scans `SKILL.md` summaries for recall and projection.

### User-device local time (0.10.0)

Desktop profiles resolve the device's OS time zone for each projection and render the local date/time together with its UTC offset and zone. Store timestamps remain UTC instants. Missing zone information omits the entire model-visible clock field; it does not produce an unknown placeholder or a UTC fallback.

Server and constrained-device profiles do not assume a user's zone. Supply a trusted, user-scoped `Arc<dyn UserLocalTimeProvider>` through `MemoryRuntime::builder().user_local_time_provider(...)`. Its `local_time_at(unix_secs)` returns `UserLocalTimeContext::new(unix_secs, utc_offset_seconds, time_zone)` for that exact instant, or `Ok(None)` when unavailable. Resolve DST per instant rather than caching a startup offset. This presentation source does not replace the persistent `MemoryClock`.

Entry exposes `EntryRuntimeFactory::open(config)?.with_user_local_time_provider(...)` and `EntryRuntime::builder(config).user_local_time_provider(...).open()`; a Manager can reuse the configured factory through `EntryRuntimeManager::from_factory(factory)`. Use separate factories for distinct users' time sources. User-local time support was introduced in 0.10.0 and is not available in v0.9.0.

## 5. Submit Governed Memory Input

Hosts may submit typed long-term candidates or a canonical extraction result.
Runtime Skill and Agent Tool experience are not caller-authored records: they
are created only by the governed post-turn learning worker after
`finalize_turn`. Section 8 shows the public candidate-write contract.

## 6. Recall And Project

```rust
use bm_sdk::{
    MemoryProjectionRequest, MemoryRecallRequest, MemoryRecallTemporalOperation, PressureLevel,
    ProceduralProjectionBindingV1, RuntimeLifecycleModeInput,
};

let recall = runtime.recall(MemoryRecallRequest {
    temporal_operation: MemoryRecallTemporalOperation::Current,
    query: "release artifacts".to_string(),
    limit: 4,
    structured_query_facets: Vec::new(),
    tool_registry_refs: Vec::new(),
})?;

let projection = runtime.project(MemoryProjectionRequest {
    binding: ProceduralProjectionBindingV1::Preview,
    temporal_operation: MemoryRecallTemporalOperation::Current,
    user_query: "How should this host release?".to_string(),
    system_max_len: 4096,
    recent_messages_limit: 8,
    pressure: PressureLevel::Normal,
    mode_input: RuntimeLifecycleModeInput::default(),
    structured_query_facets: Vec::new(),
    tool_registry_refs: Vec::new(),
})?;

let preview_block = projection.provider_payload().system_memory_block();
```

The SDK compiles model delivery from admitted sources of the mounted subject. Device state and world awareness can ground the current situation; raw diagnostic field names and source references are not presented as self-description. A missing trusted device identity is omitted. Disclosure and work boundaries remain in the block. If `system_max_len` cannot hold the minimum complete boundaries, `project` fails. Hosts must handle that error rather than trimming an SDK block and sending the remainder.

`Preview` is inspection-only and returns no selection receipt. For a real model/tool
turn, choose a stable turn id once at request ingress, project with
`ProceduralProjectionBindingV1::Turn { turn_id }`, and use that projected block in
model-context assembly unchanged, checking the bytes actually sent to the Provider against the Turn receipt digest. Pass the complete returned `selection_receipt` unchanged in
`PostTurnLearningInputV3` when finalizing the same canonical turn. A retry of that
turn reuses its id and receipt; a separate turn gets a new id even when the input
text is identical. Never reconstruct a receipt from selected ids or digests.

Feedback additionally requires an explicitly issued
`MemoryProceduralSubmissionCapability` and `finalize_turn_with_procedural_evidence`.
Ordinary turns with no feedback still use `finalize_turn` without a producer grant.
Follow [procedural evidence authority](api.md#procedural-evidence-authority)
for trusted setup, partial acceptance, revocation and capacity recovery. This contract
uses the current V3 input; do not copy the V2 input from the published 0.9.0 source.

After reopening, discover current reconciliation state through
`MemoryRuntime::procedural_reconciliation_status` or the attached official service's
`status().procedural_reconciliation`. A capacity block exposes a scope-bound job/revision
reference; only the existing SystemGovernor control can resume it after capacity is restored.
Do not persist a second recovery-job directory, reuse an old report as current authority,
or expect wake/reopen to unblock the job.

### Compilable official learning-service example

The existing Rust embedded project includes a [learning-service entry](../../examples/rust-sdk-embedded/src/bin/learning-service.rs).
It demonstrates two subject runtimes sharing one Store and SubjectRegistry, per-mounted-scope
SystemGovernor controls, official service attachment, explicit one-time producer provisioning,
typed execution/method submission, an ordinary no-feedback turn and bounded shutdown.
Each subject uses its own `chat_id` and `conversation_id`; sharing a Store/MemorySpace does not share a subject-owned conversation.
It uses no test-only harness and introduces no host-owned worker, grant table or learning policy.

From the repository root, check without starting the service:

```sh
cargo check --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --all-targets
cargo clippy --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --all-targets -- -D warnings
```

For the Linux/Windows configurations, replace the feature argument with
`--no-default-features --features desktop-linux,learning-service` or
`--no-default-features --features desktop-windows,learning-service`.
Checking these features on macOS does not prove execution on Linux/Windows.
Set `CARGO_TARGET_DIR` to an external work directory when local disk space is limited.

To run the synthetic demonstration yourself, use `cargo run --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --bin learning-service`.
It creates only an in-process InMemory Store and official worker thread and counts words in fixed
synthetic text. It opens no real data, creates no network listener, reads no keys and calls no Provider.
Without a model binding, successful submission is not completed semantic learning; one execution
witness does not establish an active method or promote a Runtime Skill.
The example neither verifies persistent reopen nor waits for all background work to finish.

Its `expected_revision: None` is only for this fresh ephemeral Store. Persistent hosts must retain/query
existing binding references and manage revisions explicitly, never automatically regrant on each
startup or turn. Adapt `GovernanceBindingSource` and `GovernanceCredentialResolver` to the product's
one configuration owner for real model execution; they are deliberately unconfigured here.
See the [0.15.0 macOS SDK source notes](release-notes-0.15.0.md) for governed learning recovery and the [0.14.0 notes](release-notes-0.14.0.md) for perception.

The host remains responsible for final ordering of system, developer, user, and
tool messages.

## Visual Perception On The macOS SDK

The host chooses when to look. It owns capture, OS permission and UI indicators, metadata removal, compression, audio removal from video, pre-send screening, the Provider request, and consent for each media recipient. `VisualInput` accepts `Image`, `FrameStream`, or silent `Video`; raw temporary media stays in memory until Beetle admits an optional bounded evidence copy. `PerceptionRetentionCeiling::{CurrentTurn, EphemeralSession, DurableSemantic, DurableMedia}` is an upper bound, not an instruction to remember every frame.

The minimum host sequence is:

1. Register a `PerceptionHostHandle` with `register_perception_host(host_id, device_id)` and publish one `VisualToolRegistrySnapshot` through `register_visual_tool_snapshot`. Its `PerceptionCapabilitySnapshot` uses `Absent`, `PresentUnavailable`, or `Available`, with a distinct unavailable reason and the host/device/source generation. The tool registry is the source of current callable capability; another device's camera is not implicitly callable.
2. Call `authorize_visual_source` with the exact source key, revocation epoch, consent and retention ceiling, then `submit_visual_input` with a validated `PerceptionInputEnvelope<VisualInput>`, `VisualTurnPosition`, and optional typed `VisualCaptureContext`. A host camera source requires a device. A user-shared photo uses `HumanUserSharedMedia` and `UserVisualAttachmentBinding`; obtain its actual `message_id` with `CanonicalTurnDelta::planned_input_message_id`, not a guessed ID. Closing the camera does not disable user-shared photos.
3. For a turn, use `project_with_options(request, MemoryProjectionOptions::new().perception_host(&host))` with `ProceduralProjectionBindingV1::Turn { turn_id }`. Deliver its unchanged `system_memory_block()` and initial `provider_payload().visual_delivery()` together. If the host captures later in the same turn, call `append_visual_delivery` and append the returned packet to a later model step. Label host camera media as a restricted observation even if a Provider requires a `user` wire role; it is not the user's message.
4. At the Provider boundary, call `attest_visual_delivery` with the actual final request body, ordered sent media bytes, wire positions, and declared transforms. Call `record_visual_provider_response` when a bound response is available. A prepared packet by itself is not proven delivery. Before durable learning from the reply, use `prepare_turn_visual_external_uses` for SDK-known visual sources, add every other external item, and submit a sorted `TranscriptExternalContentManifestV1` through `submit_turn_external_content_manifest`. Completeness is host-attested; Beetle checks the known receipts, replay owners, and tool observations. A missing or conflicting manifest fails closed for visual persona growth and source-free text learning.
5. To let Beetle decide what is worth remembering, authorize the separate inference recipient with `authorize_visual_inference`, then call `infer_visual_for_memory(input_id, client)` with a `BeetleVisualInferenceClient`. Beetle supplies the inference prompt and validates its response; the host bridge sends media only to that authorized recipient. `memory_worthy=false` leaves an ordinary passing view unpromoted. The host cannot submit a final classification, fact, or memory decision.

On camera disable or permission withdrawal, call `revoke_visual_source` (or `revoke_all_current_visual_sources`) and stop replaying old media and derived replies in the host's Provider context. `clear_perception_session` clears session-local media. User-facing memory controls are `list_visual_memory`, `read_visual_memory_media`, `forget_visual_memory`, and `forbid_visual_source_memory`; the host authenticates the human before exposing those calls. Default `export_memory_space` carries governed visual semantics without image bytes. Use `export_memory_space_with_visual_media` only for an explicitly permitted private-media export; `import_memory_space` checks the exact scope, archive root, tombstones, revocation, source bans, and current retention before an atomic replace. The current Store cannot import or open a Store written by v0.14.0.

These calls define the SDK integration contract. This repository does not configure a real camera, Provider adapter, or downstream UI for a host application.

## 7. Maintain With Explicit LLM Injection

`MemoryRuntime::maintain` is available for hosts that configure an LLM client. Generic adapters reject maintain because they cannot safely invent the LLM/HTTP boundary for the application.

```rust
let capabilities = runtime.capabilities();
if capabilities.lifecycle.maintain_lightweight.visible {
    // Call runtime.maintain(...) from the host path that owns LLM injection.
}
```

## 8. Submit Memory Candidates, Not Store Mutations

Hosts should submit candidate facts or governed evidence and let Beetle Memory decide
which memory plane may change. This keeps SDK, HTTP, gateway, and future hosts
on the same memory-governance contract.

```rust
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryEvidenceAuthority,
    MemoryPrivacyClass, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
    MemoryWriteCandidate, MemoryWriteRequest,
};

runtime.write(MemoryWriteRequest::Candidates {
    candidates: vec![MemoryWriteCandidate {
        candidate_id: "turn-1:preferred-name".to_string(),
        authority: MemoryEvidenceAuthority::UserAsserted,
        target: MemoryCandidateTarget::LongTermMemory {
            kind: LongTermMemoryKind::Profile,
            topic: "preferred_name".to_string(),
        },
        long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
        privacy: MemoryPrivacyClass::SharedWithSubject,
        content: MemoryCandidateContent::Text {
            topic: "preferred_name".to_string(),
            body: "The user prefers to be called Qingchuan.".to_string(),
            keywords: vec!["name".to_string()],
        },
        evidence_refs: vec!["chat-1:turn-1".to_string()],
        canonical_entities: Vec::new(),
        semantic_judgment: Some(MemoryCandidateSemanticJudgment {
            source: MemorySemanticJudgmentSource::RuntimeGate,
            decision: MemoryCandidateSemanticDecision::Accept,
            governed_target: None,
            reason: "explicit user statement accepted by the runtime gate".to_string(),
        }),
    }],
})?;
```

If post-turn LLM services are unavailable, `finalize_turn` still commits the
transcript and atomically creates an exact `PostTurnGovernanceJob` intent. The durable
intent is the recovery truth; a wake signal is only a hint.

To use the official network model executor, enable `governance-model-client-std` on `bm-entry` and use the same profile as `bm-sdk`. For an embedded desktop consumer in this checkout:

```toml
bm-entry = { path = "crates/entry", default-features = false, features = ["profile-desktop-macos-embedded-sdk", "governance-model-client-std"] }
```

`bm_entry::entry_governance_model_client_compiled()` reports the compiled capability. Configuring an endpoint/model/key cannot supply a missing compiled executor: the official service reports capability unavailable, retains the job, and sends no Provider request. The offline example above deliberately does not enable or call a model and does not prove semantic learning completion. Production still uses the host's single `GovernanceBindingSource` / `GovernanceCredentialResolver`; do not create a second model configuration.

For a committed authorized turn, retry the exact same request and sealed capability. The SDK verifies the Store-private raw input commitment and returns existing intent identities without creating work. A missing intent is recovered only under current producer/source authority with exact Store preconditions. A revoked producer may receive the minimal historical receipt when all intents exist, but cannot authorize new intake or missing-intent recovery. Masked or deleted raw content rejects replay.

Production hosts attach the official `bm-entry::MemoryLearningService` to the
existing `Arc<MemoryRuntime>`. The service consumes the SDK-owned
`MemoryLearningEngine`, which alone performs bounded discovery, reconciliation,
lease/CAS fencing, current transcript/subject/privacy admission, minimum
Provider disclosure, strict candidate validation, retry classification, memory
mutation, and terminal receipt/audit closure. Additional runtimes may be
attached only when Store, Subject Registry, and MemorySpace authority match.
Credential or Provider changes are sent as typed notifications that re-read the
same host-owned source; raw credentials are never persisted.

Hosts must not claim jobs, run governance transitions, assemble memory
mutations, or implement a second queue/worker/retry policy. Operator and
attachment status reads must use the SDK-minted typed inspection authority;
unauthorized or cross-subject requests fail before job identity or reason detail
is returned. The 0.11.2 source accepts only Store v16 and rejects v15 and earlier without writing. Owners may explicitly
recreate disposable development stores; the runtime neither deletes real data nor
provides automatic migration or a compatibility reader.

`project()` returns `MemoryProjectionReport.audit` as the projection diagnostic
source of truth. It includes source planes, selected ids, section chars,
source/render budgets, scope, and private gate decisions. Hosts may display
these fields, but must not infer projection behavior by reading store internals.

For conservative compaction, call `MemoryRuntime::run_retention_compaction()`.
It only runs SDK-owned hygiene, factual evidence metadata compaction, and runtime
skill governance, and reports `host_direct_deletion_allowed=false`; quota
pressure must not let hosts delete accepted memory.

## 9. Manage Accepted Long-Term Memory

When users later ask to inspect, correct, delete, forget, or restrict long-term memory, hosts should call the long-term memory control surface. Hosts may own natural-language command interpretation and UI display, but they must not maintain a shadow memory editor in their own local database.

```rust
use bm_sdk::{
    MemoryLongTermControlView, MemoryLongTermListRequest, MemoryLongTermMutation,
    MemoryLongTermMutationRequest, MemoryLongTermTarget, LongTermMemoryQuery,
    RuntimeLifecycleModeInput,
};

let page = runtime.list_long_term_memory(MemoryLongTermListRequest {
    query: LongTermMemoryQuery {
        topic: Some("preferred_editor".to_string()),
        limit: 8,
        ..LongTermMemoryQuery::default()
    },
    cursor: None,
    limit: 8,
    view: MemoryLongTermControlView::HostUi,
})?;

if let Some(record) = page.records.first() {
    let report = runtime.mutate_long_term_memory(MemoryLongTermMutationRequest {
        operation: MemoryLongTermMutation::Delete {
            target: MemoryLongTermTarget::RecordId(record.record.id.clone()),
        },
        reason: "user requested deletion".to_string(),
        dry_run: false,
        mode_input: RuntimeLifecycleModeInput::default(),
    })?;
    assert!(report.accepted);
}
```

Hosts cannot declare confirmation on `LongTermMemoryDraft`. Ordinary create, upsert,
extraction, Adapter metadata, citations, and observer logs remain unconfirmed. Every
explicit `MemoryLongTermMutation::Correct` creates immutable typed correction evidence,
including when the replacement text is unchanged. Confirmation is separate: the SDK adds
typed human-confirmation evidence only when the exact actor is an active `HumanUser` in
the current `SubjectRegistry`. Corrections by an `AgentPersona`, `SystemGovernor`, or a
suspended human remain unconfirmed. Both evidence records bind the exact memory space,
actor, predecessor/successor, time, and same-transaction control revision. `Supersede`
clears confirmation instead of transferring it to another owner.

### Durable mutation results (Adapter V2)

Adapter V2 gives `Write`, `LongTermMutate`, and `LongTermPolicy` a Store-owned durable operation receipt.
The first successful execution returns `Accepted` with a receipt. Retrying the same
operation identity with the same canonical intent returns terminal-success `Replayed`
with that same receipt and does not add another effect, revision, audit, or event. Reusing
the identity for a different intent is a conflict.

Durable `Write`, `LongTermMutate`, and `LongTermPolicy` requests must provide a stable, non-sensitive
idempotency key through the transport. The Adapter hashes that key before persistence and
rejects a durable mutation when the key is absent; it never substitutes a one-shot generated
identity that the caller could not reproduce after a lost response. Adapter V1 accepts reads
only. Other V2 mutations are explicitly non-durable (or have a separate domain-owned
receipt); inspect both the Adapter capability report and the SDK mutation inventory instead
of assuming global exactly-once behavior. Receipts remain pinned until Store capacity is
exhausted; the Store then fails the whole mutation closed and never evicts an older receipt
silently.

Bulk `forget_by_query` must run a dry-run preview before execution and then pass the confirmation token. Use `MemoryLongTermPolicyRequest` for "do not remember this kind of thing again" or pausing future long-term memory updates for a scope; policies do not retroactively delete accepted records.

In 0.11.2, Transcript raw delete/mask atomically withdraws derived factual evidence and facet/graph associations. Accepted facts and independent evidence remain; deleting the fact still goes through `mutate_long_term_memory`. Inspect suppression rules through `list_memory_governance_policies` / `get_memory_governance_policy`, then resume using the exact policy ID/revision and a stable operation ID. Rules apply to the mounted subject, even when multiple Agents share one HumanUser actor. Runtime Skill edit/retire only manages procedural runtime skill memory and is not the control surface for ordinary long-term memory; retire appends a terminal revision and preserves owner lineage.

## 10. Host Turn Lifecycle

A complete SDK host turn uses one public path:

1. Open a `MemoryStoreHandle` and pass it through `MemoryRuntime::builder().store(...)`; persistence engines, raw transactions, and writable store traits are not public runtime paths.
2. Build `MemoryIdentity` and `MemoryScope` from stable host owner, agent, channel, and conversation ids.
3. Submit `MemoryWriteRequest::Candidates` for factual candidates. Caller-authored procedures and procedural retargeting are rejected; submit actual execution evidence through the explicitly authorized `finalize_turn_with_procedural_evidence` path for governed procedural learning.
4. Finalize the turn through canonical turn semantics when transcript governance is required.
5. Use `recall` and `project` to build model context; do not assemble memory planes in the host.
6. Use `inspect` for operator visibility and safe recovery context.
7. Use typed memory-space export, direct same-scope import, and replay for replacement or release gates.

For 0.12.0, populate `CanonicalTurnDelta.assistant_messages` in delivery order. For example, a cancelled turn may include a complete message followed by its final settled interrupted prefix:

```rust
use bm_sdk::{TranscriptAssistantMessage, TranscriptInputMessage};

let assistant_messages = vec![
    TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant("First reply.")),
    TranscriptAssistantMessage::interrupted_delivered_prefix(
        TranscriptInputMessage::assistant("The delivered part of the next reply."),
    ),
];
```

Set `delivery_status` to `Cancelled` for that turn and pass the messages to `finalize_turn` as part of its canonical delta. `Delivered` accepts only complete messages; `Cancelled`, `UpstreamFailed`, and `IncompleteStream` permit at most one interrupted delivered prefix at the end. The 16-message and 4 KiB-per-message limits reject the entire turn on overflow. Retry with the original turn id and complete canonical payload; do not reconstruct it from the remaining stream buffer.

Generic host fixtures and Beetle-derived fixtures under `fixtures/sdk-host-readiness/` follow this same path. Beetle-derived data is current-contract host evidence only, not a special SDK or compatibility branch.

## 11. Archive Import And Replay

```rust
use bm_sdk::{
    MemoryArchiveScope, MemoryReplayRequest, MemorySpaceExportRequest, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy,
};

let replay = runtime.replay(MemoryReplayRequest {
    chat_id: "chat-1".to_string(),
    limit: 32,
})?;

let scope = MemoryArchiveScope::subject(
    runtime.memory_space_id(),
    runtime.subject_id(),
)?;
let private_material_policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
let exported = runtime.export_memory_space(MemorySpaceExportRequest {
    scope: scope.clone(),
    private_material_policy,
})?;

assert_eq!(&exported.archive.root().scope, &scope);
target_runtime.import_memory_space(MemorySpaceImportRequest {
    scope,
    expected_private_material_policy: private_material_policy,
    archive: exported.archive,
})?;
```

Public recovery never accepts a free-form continuity snapshot. The source and target runtimes, request, and opaque archive root must declare the exact same `MemoryArchiveScope` and private-material policy before replacement begins.

The archive root is the portable integrity report. Inspect its schema id/version, exact scope, private-material policy, JSON/event counts and byte counts, and canonical `closure_sha256`. Import recomputes that root before any backend mutation and atomically replaces only the declared scope. Bootstrap and full continuity modes belong only to the internal Soul-recovery bundle.

## 11. Operator Inspect

```rust
use bm_sdk::{MemoryInspectionRequest, PressureLevel, RuntimeLifecycleModeInput};

let inspect = runtime.inspect(MemoryInspectionRequest {
    query: "archive readiness".to_string(),
    system_max_len: 4096,
    pressure: PressureLevel::Normal,
    mode_input: RuntimeLifecycleModeInput::default(),
})?;

assert!(inspect.capabilities.inspection.visible);
```

Operator inspect is the supported path for selected ids, plane evidence,
capability visibility, deferred governance queue state, lifecycle diagnosis, and
safe actions. A host UI may display this report, but it must not infer write
decisions, replay state, or projection contents from private store files.

## 12. Host Forbidden Zones

Hosts must not:

- write memory plane files directly;
- decide plane routing outside `MemoryRuntime`;
- maintain a second long-term extraction, subject, soul, private garden, or procedural write policy;
- build memory projection by reading store internals;
- treat Beetle, an IDE, Ollama, or a device channel as a kernel source kind;
- swallow deferred governance jobs or retry them with host-owned semantics;
- keep compatibility fields that pollute the current SDK contract.

## 13. Check Capabilities Before Exposing UI Or Tools

```rust
let catalog = runtime.capabilities();
if catalog.adapter.http.visible {
    // It is safe for this profile/policy/privacy combination to expose HTTP.
}
```

Do not expose a protocol or operation just because the crate compiles. The capability catalog is the runtime truth.

## 14. Suggested Host Tests

Add a smoke test in the integrating project that:

1. Opens the selected backend through `MemoryStoreHandle`.
2. Builds `MemoryRuntime` through `MemoryRuntime::builder().store(handle)`.
3. Writes one `MemoryWriteCandidate` and checks the governance report.
4. Finalizes one turn with maintenance unavailable and verifies a deferred job.
5. Checks `deferred_governance_report()` and `inspect.deferred_governance`.
6. Recalls or projects the candidate-backed memory from a different chat and checks `MemoryProjectionReport.audit`.
7. Calls `run_retention_compaction()` and verifies that host deletion of accepted memory is not allowed.
8. Exports an opaque archive, imports it into a runtime with the same exact typed scope and policy, and checks the governed archive root.
9. Runs operator inspect and replay against the replaced scope.

The historical [0.9.0 source notes](release-notes-0.9.0.md) describe projection changes that retained Store v14. The 0.11.2 source instead requires Store v16; never apply the historical no-rebuild statement to this clean break.
