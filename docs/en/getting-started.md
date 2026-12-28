# Getting Started

Use this guide when embedding the current SDK source contract (workspace version `0.16.0`, current persistence **Store v37**, `STORE_SCHEMA_VERSION = 37`) into a Rust host. [0.16.0 source notes](release-notes-0.16.0.md) cover Store v21 append-only `wal.log` / `EmbeddedStorageIo`, cross-session working continuity, `finalize_turn_batch`, `project_brief`, and cooperative learning yield; [0.15.2 source notes](release-notes-0.15.2.md) cover Anthropic governance protocol bindings, in-process recovery/archive capabilities, and verified archive byte persistence; [0.15.1 source notes](release-notes-0.15.1.md) cover embedded persistence and cross-platform SDK contracts; [0.15.0 source notes](release-notes-0.15.0.md) cover governed learning recovery; the [0.14.0 notes](release-notes-0.14.0.md) cover perception. The `v0.16.0` Git tag must be verified before treating it as published. For protocol deployment, start here and then read [Adapters](adapters.md).

## Dependency

From this repository:

```toml
[dependencies]
bm-sdk = { path = "crates/sdk", features = ["profile-desktop-macos-embedded-sdk"] }
```

Only after `v0.16.0` has been published and verified can an external repository use the source tag (a crates.io publication is separate):

```toml
[dependencies]
bm-sdk = { version = "0.16.0", git = "https://github.com/Openbeetles/beetles-memory", tag = "v0.16.0", features = ["profile-desktop-macos-embedded-sdk"] }
```

Select exactly one desktop embedded feature for the host OS: `profile-desktop-macos-embedded-sdk`, `profile-desktop-windows-embedded-sdk`, or `profile-desktop-linux-embedded-sdk`. Linux desktop hosts must not use a server or dev-full profile.

The current Store does not read data written by v0.14.0 and provides no automatic migration. Use a new Store until the data owner has decided how to handle an older one; archive import is not a schema migration path.

## Build A Runtime

```rust
use bm_sdk::{
    AgentSkillDirConfig, MemoryIdentity, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    ProfileId, StoreBackendConfig,
};

fn build_runtime() -> bm_sdk::Result<MemoryRuntime> {
    // Use DesktopWindowsEmbeddedSdk or DesktopLinuxEmbeddedSdk on those desktop hosts.
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let store = MemoryStoreHandle::open(StoreBackendConfig::in_memory(profile)?)?;

    MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default")?)
        .scope(MemoryScope::new("local", "chat-1")?)
        .store(store)
        .add_agent_skill_dir(AgentSkillDirConfig::read_only(
            "./skills",
            "host-project",
        ))
        .build()
}
```

The default single-agent entry only needs `owner_id + agent_id`. The SDK creates `space:<owner_id>`, the hidden `system_governor`, the primary `human_user`, and the default `agent:<agent_id>` subject automatically. Only advanced multi-subject hosts need to pass a custom subject registry, relationship graph, or mounted subject.

`add_agent_skill_dir` is optional. It mounts a standard Agent Skill directory read-only so recall and projection can use `SKILL.md` summaries without letting Beetle Memory add, edit, import, delete, or execute those skills.

## Recall And Project

```rust
use bm_sdk::{
    MemoryProjectionRequest, MemoryRecallRequest, MemoryRecallTemporalOperation,
    PressureLevel, ProceduralProjectionBindingV1, RuntimeLifecycleModeInput,
};

let runtime = build_runtime()?;

let recall = runtime.recall(MemoryRecallRequest {
    temporal_operation: MemoryRecallTemporalOperation::Current,
    query: "release artifacts".to_string(),
    limit: 4,
    structured_query_facets: Vec::new(),
    tool_registry_refs: Vec::new(),
})?;
assert_eq!(recall.query, "release artifacts");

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
assert!(projection.provider_payload().system_memory_block().len() <= 4096);
```

Hosts submit typed long-term candidates or canonical turns. Runtime Skill and
Agent Tool experience are created only by Beetle Memory's governed post-turn
learning worker; there is no public manual procedural-write shortcut.

## Optional Vision On macOS

The host owns capture, camera permission and UI, pre-send screening, media conversion, recipient consent, and final Provider requests. Register one `PerceptionHostHandle` and its `VisualToolRegistrySnapshot`, authorize the source, then submit a `PerceptionInputEnvelope<VisualInput>`. Use `project_with_options(request, MemoryProjectionOptions::new().perception_host(&host))` for the turn's subject-aware capability and initial `provider_payload().visual_delivery()`; use `append_visual_delivery` for a later image in the same turn. Return the actual request through `attest_visual_delivery` and, when available, `record_visual_provider_response`. See the exact [integration order](integration.md#visual-perception-on-the-macos-sdk) and [API contract](api.md#0140-visual-perception-macos-sdk).

Beetle decides what becomes memory through `infer_visual_for_memory` and its authorized visual inference bridge. A host that wants durable learning from a visual reply must also submit a complete, host-attested `TranscriptExternalContentManifestV1`; a visual packet alone is not a memory fact. This guide does not configure a camera or a live visual Provider.

## Run Examples

```bash
cargo generate-lockfile --manifest-path examples/rust-sdk-embedded/Cargo.toml
cargo generate-lockfile --manifest-path examples/server-runtime/Cargo.toml
cargo generate-lockfile --manifest-path examples/linux-device/Cargo.toml
cargo generate-lockfile --manifest-path examples/esp-standalone-memory/Cargo.toml
cargo generate-lockfile --manifest-path examples/esp-embedded-sdk/Cargo.toml

cargo run --manifest-path examples/rust-sdk-embedded/Cargo.toml
cargo run --manifest-path examples/server-runtime/Cargo.toml
cargo run --manifest-path examples/linux-device/Cargo.toml
cargo run --manifest-path examples/esp-standalone-memory/Cargo.toml
cargo run --manifest-path examples/esp-embedded-sdk/Cargo.toml
```

Each standalone example owns a local ignored lockfile. Generate it once after dependency changes; all subsequent runs are locked. These example lockfiles are local build artifacts and are not release inputs.

## Next Documents

- Read [Architecture](architecture.md) before changing crate boundaries or adding a transport.
- Read [Integration Guide](integration.md) to embed the SDK into a Rust host.
- Read [Deployment Guide](deployment.md) to run through `bm-entry` and protocol adapters.
- Read [CLI Usage](cli-usage.md) for local operator commands and SQLite smoke tests.
