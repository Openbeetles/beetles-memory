# 集成文档

本文描述当前 `bm-sdk` 源码合同（工作区版本 `0.16.0`）：第一人称主体投影、跨会话近期连续体、批量回合提交、紧凑投影入口、视觉感知、受治理视觉记忆、后台治理故障恢复／协作让权与嵌入式硬件 SDK 集成。`v0.16.0` 历史发布见 [0.16.0 源码发布说明](release-notes-0.16.0.md)，当前源码已升级至 **Store v37**（`STORE_SCHEMA_VERSION = 37`），拒绝读取 Store v36 及更早代次数据（含标签对应的 Store v21），不提供自动迁移。

[API 变更](api.md#runtime-操作)所述历史 0.11.2 长期记忆控制合同使用 material v6 / control revision v4；0.12.0 源码保留这些合同，同时改变 transcript 回合输入和 Store schema。历史 v0.10.0 tag 不变。

## 1. 选择 Profile

按部署目标和运行角色选择 profile：

| 场景 | Profile feature | `ProfileId` |
| --- | --- | --- |
| Beetle Memory macOS 独立桌面 App | `profile-desktop-macos-standalone-memory` | `ProfileId::DesktopMacosStandaloneMemory` |
| macOS Rust desktop host | `profile-desktop-macos-embedded-sdk` | `ProfileId::DesktopMacosEmbeddedSdk` |
| Windows Rust desktop host | `profile-desktop-windows-embedded-sdk` | `ProfileId::DesktopWindowsEmbeddedSdk` |
| Linux Rust desktop host | `profile-desktop-linux-embedded-sdk` | `ProfileId::DesktopLinuxEmbeddedSdk` |
| Linux 硬件板端 embedded SDK host | `profile-linux-device-embedded-sdk` | `ProfileId::LinuxDeviceEmbeddedSdk` |
| Linux 硬件设备 standalone runtime | `profile-linux-device-standalone-memory` | `ProfileId::LinuxDeviceStandaloneMemory` |
| Linux server memory gateway | `profile-server-linux-memory-gateway` | `ProfileId::ServerLinuxMemoryGateway` |
| ESP embedded SDK host | `profile-esp-embedded-sdk` | `ProfileId::EspEmbeddedSdk` |
| ESP standalone memory runtime | `profile-esp-standalone-memory` | `ProfileId::EspStandaloneMemory` |

## 2. 添加依赖

在本仓库内开发：

```toml
[dependencies]
bm-sdk = { path = "crates/sdk", features = ["profile-desktop-macos-embedded-sdk"] }
```

所有 Beetle crate 必须来自同一源码 tag。源码发布不代表 crates.io 上传；只有 `v0.16.0` 发布并完成远端回读后，外部 SDK 消费者才可这样接入：

```toml
[dependencies]
bm-sdk = { version = "0.16.0", git = "https://github.com/Openbeetles/beetles-memory", tag = "v0.16.0", features = ["profile-desktop-macos-embedded-sdk"] }
```

每次构建只使用一个 profile feature。Linux desktop、Linux device 与 Linux server 是三个不同部署目标，禁止相互替代。

## 3. 打开 Store

测试和短生命周期 session：

```rust
use bm_sdk::{MemoryStoreHandle, ProfileId, StoreBackendConfig};

let profile = ProfileId::DesktopMacosEmbeddedSdk;
let store = MemoryStoreHandle::open(StoreBackendConfig::in_memory(profile)?)?;
```

桌面、Linux 设备或服务器需要持久化时，传入 SQLite 数据库文件的绝对路径。

```rust
let store = MemoryStoreHandle::open(StoreBackendConfig::sqlite(
    "/var/lib/beetle-memory/memory.sqlite3",
    ProfileId::ServerLinuxMemoryGateway,
)?)?;
```

`StoreBackendConfig::sqlite(path, profile)` 默认启用原生 SQLite WAL 模式（`SqliteJournalMode::Wal`，单写连接加并发只读连接池）并开启 `fsync = true`。可通过 `with_sqlite_journal_mode`、`with_sqlite_reader_pool_size` 与 `with_fsync` 调整日志模式、并发读池与刷盘策略，需要单文件强擦除时可切换至 `SqliteJournalMode::DeleteStrict`（`journal_mode=DELETE` 加 `secure_delete=ON`）。

ESP 持久化固件（如挂载在 `/storage` 的 ESP-IDF LittleFS）应使用 `StoreBackendConfig::embedded_persistent(root, profile)` 并注册真实固件资源探针；仅在测试或无需断电保留时使用 `in_memory(profile)`：

```rust
let store = MemoryStoreHandle::open_with_firmware_resource_probe(
    StoreBackendConfig::embedded_persistent("/storage/bm", ProfileId::EspEmbeddedSdk)?,
    firmware_probe,
)?;
```

## 4. 构建 Runtime

```rust
use bm_sdk::{AgentSkillDirConfig, MemoryIdentity, MemoryRuntime, MemoryScope};

let runtime = MemoryRuntime::builder()
    .identity(MemoryIdentity::new("agent-main", "owner-default")?)
    .scope(MemoryScope::new("local", "chat-1")?)
    .store(store)
    .add_agent_skill_dir(AgentSkillDirConfig::read_only("./skills", "host-project"))
    .build()?;
```

`agent_id` 标识 agent 实例。`owner_id` 标识 owner 或 tenant。普通 single-agent 宿主不需要传 `subject_id`：SDK 会自动生成 `space:<owner_id>` 和默认 `agent:<agent_id>` 主体，并隐藏 `system_governor` / `human_user` / relationship graph 细节。只有高级多主体宿主才显式配置 subject registry、relationship graph 或 mounted subject。`channel` 和 `chat_id` 定义 runtime 操作的默认 memory scope。

`add_agent_skill_dir` 是可选只读挂载。标准 Agent Skill 的添加、编辑、导入、删除和执行仍归宿主；Beetle Memory 只扫描 `SKILL.md` 摘要参与召回和投影。

### 用户本地时间（0.10.0）

桌面 profile 默认读取用户设备的系统时区，并在每次投影中输出完整本地日期、时间、UTC 偏移和时区。Store 时间仍是 UTC；修改设备时区无需重建 Runtime。拿不到时区时省略整个模型可见时间字段，不显示“未知”，也不退回 UTC。

服务端和受限设备默认不假定用户时区。宿主可通过 `MemoryRuntime::builder().user_local_time_provider(Arc<dyn UserLocalTimeProvider>)` 注入可信、按用户隔离的来源。`local_time_at(unix_secs)` 返回该精确 instant 的 `UserLocalTimeContext::new(unix_secs, utc_offset_seconds, time_zone)`；临时不可用返回 `Ok(None)`。必须按 instant 处理夏令时，不缓存启动时的固定偏移，也不把 LLM 推断当时区来源。此接口不改变 `MemoryClock` 的持久化时钟职责。

官方 Entry 对应入口是 `EntryRuntimeFactory::open(config)?.with_user_local_time_provider(...)` 和 `EntryRuntime::builder(config).user_local_time_provider(...).open()`，Manager 可通过 `EntryRuntimeManager::from_factory(factory)` 复用已绑定来源的 Factory。不同用户的时间来源应使用各自的 Factory。该能力自 0.10.0 引入，v0.9.0 不提供。

## 5. 提交受治理的记忆输入

宿主可以提交 typed long-term candidate 或 canonical extraction 结果。Runtime Skill
和 Agent Tool 经验不是 caller-authored record：它们只能在 `finalize_turn` 之后由受治理的
post-turn learning worker 创建。第 8 节给出了公共 candidate write 合同。

## 6. 召回与投影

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

模型交付块已由 SDK 从当前挂载主体的已准入来源编译。设备状态和世界感知可以形成有根据的当前处境，但 SDK 不把原始运维字段或来源引用当作主体自述；缺可信设备身份时省略设备身份。披露与工作边界继续随块交付。`system_max_len` 装不下最低完整边界时 `project` 返回错误，宿主应处理该错误，不得截断 SDK 返回文本后继续发送。

`Preview` 只用于检查，不返回 selection receipt。真实 model/tool turn 必须由宿主在请求入口
一次性选择稳定 turn id，再用 `ProceduralProjectionBindingV1::Turn { turn_id }` 投影并把
该 memory block 原样放入模型上下文，并核对最终发往 Provider 的字节与 Turn 回执摘要一致。完成同一个 canonical turn 时，要在
`PostTurnLearningInputV3` 中原样提交完整 `selection_receipt`。同一 turn 的重试复用 id 与
receipt；即使输入正文相同，另一个 turn 也必须使用新 id。禁止从 selected ids 或 digest
重建 receipt。

有反馈的提交还必须使用显式签发的
`MemoryProceduralSubmissionCapability` 和 `finalize_turn_with_procedural_evidence`。
无反馈普通回合仍直接使用 `finalize_turn`，不要求 producer grant。
受信初始化、部分接受、撤权与容量恢复见 [程序性证据声明权](api.md#程序性证据声明权)。
当前使用 V3 input，不能照搬已发布 0.9.0 源码的 V2 input。

重开后通过 `MemoryRuntime::procedural_reconciliation_status` 或官方服务 attachment 的
`status().procedural_reconciliation` 发现当前重算状态。容量阻断返回绑定主体范围的
job/revision 引用；解决容量问题后，仍须使用原有 SystemGovernor 控制能力显式恢复。
不要另存恢复任务目录、把旧报告当作当前授权，或期待 wake/重开自动解除阻断。

### 可编译的官方学习服务示例

现有 Rust embedded 工程的 [learning-service 入口](../../examples/rust-sdk-embedded/src/bin/learning-service.rs)
展示同一 Store/SubjectRegistry 下两个主体的 Runtime、按 mounted scope 的 SystemGovernor 控制能力、
官方服务附着、一次显式 producer 注册、typed 执行事实/方法提交、无反馈普通回合和有期限的关闭。
两个主体分别使用自己的 `chat_id` 和 `conversation_id`；共享 Store/MemorySpace 不等于共享一条主体拥有的会话。
它不使用测试专用 harness，也不创建宿主自己的 worker、grant 表或学习规则。

在仓库根目录静态检查（不启动服务）：

```sh
cargo check --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --all-targets
cargo clippy --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --all-targets -- -D warnings
```

Linux/Windows 配置分别增加 `--no-default-features --features desktop-linux,learning-service`
或 `--no-default-features --features desktop-windows,learning-service`，替代原 `--features`。
在 macOS 上检查这些 feature 只证明配置编译，不证明 Windows/Linux 目标运行。
编译缓存可通过 `CARGO_TARGET_DIR` 指向外置工作目录。

如需亲自运行合成演示，使用 `cargo run --manifest-path examples/rust-sdk-embedded/Cargo.toml --features learning-service --bin learning-service`。
运行时仅创建进程内 InMemory Store 和官方后台线程，执行固定合成文本的词数统计；不打开真实数据，
不监听网络，不读取 Key，也不调用 Provider。未配置模型时，提交成功不等于语义学习完成；一次方法见证也不等于方法已激活或 Skill 已晋升。
该示例没有验证持久重开或等待全部后台任务结束，不能当作这些能力的验收证明。

示例的 `expected_revision: None` 只用于本次新建的易失 Store。持久宿主应保存/查询既有 binding 引用并显式管理其 revision，
不能在每次启动或每个回合自动重授权限。真实模型配置与凭证分别通过既有 `GovernanceBindingSource`、
`GovernanceCredentialResolver` 接入产品的同一配置真源；本示例刻意不配置它们。
后台治理故障恢复见 [0.15.0 macOS SDK 源码说明](release-notes-0.15.0.md)；感知合同见 [0.14.0 说明](release-notes-0.14.0.md)。

system、developer、user、tool message 的最终排序仍归宿主 prompt assembly。

## macOS SDK 视觉感知

是否查看由宿主决定。宿主负责采集、系统权限与界面提示、去元数据、压缩、视频去音轨、发送前筛查、最终 Provider 请求，以及向每个媒体接收方取得同意。`VisualInput` 接受 `Image`、`FrameStream` 或无音轨 `Video`；原始临时媒体只驻内存，直到 Beetle 按治理规则准入可选的有界媒体证据。`PerceptionRetentionCeiling::{CurrentTurn, EphemeralSession, DurableSemantic, DurableMedia}` 是保存上限，不要求逐帧记忆。

最小接入顺序：

1. 用 `register_perception_host(host_id, device_id)` 登记 `PerceptionHostHandle`，再以 `register_visual_tool_snapshot` 提交 `VisualToolRegistrySnapshot`。其中 `PerceptionCapabilitySnapshot` 区分 `Absent`、`PresentUnavailable`、`Available`，不可用原因和宿主／设备／来源代次须准确。当前工具注册表是能否调用的真源；另一台设备的相机不会自动变成此设备的眼睛。
2. 用 `authorize_visual_source` 为精确来源键、撤权代次、同意与保存上限授权；然后提交校验过的 `PerceptionInputEnvelope<VisualInput>`，带 `VisualTurnPosition` 和可选的类型化 `VisualCaptureContext`。宿主相机来源必须绑定设备。用户主动分享照片使用 `HumanUserSharedMedia` 与 `UserVisualAttachmentBinding`；先用 `CanonicalTurnDelta::planned_input_message_id` 取得真实消息 ID，不要猜。关闭摄像头不等于禁止用户发照片。
3. 回合投影用 `project_with_options(request, MemoryProjectionOptions::new().perception_host(&host))`，绑定 `ProceduralProjectionBindingV1::Turn { turn_id }`。把原样 `system_memory_block()` 与初始 `provider_payload().visual_delivery()` 一起交付。回合中途新画面用 `append_visual_delivery`，并把追加包放进后续模型步骤。即使 Provider 只允许 `user` 线协议角色携图，宿主相机画面仍须标成受限观察，不能记录成用户发言。
4. 在 Provider 边界用 `attest_visual_delivery` 回传最终请求正文、实际发送的有序媒体字节、线协议位置和声明的转换；有绑定的响应时调用 `record_visual_provider_response`。仅准备交付包不等于证明实际送达。要让视觉影响后的回复进入持久学习，先用 `prepare_turn_visual_external_uses` 取得 SDK 已知视觉来源，加上其他一切外部内容，提交排序后的 `TranscriptExternalContentManifestV1` 至 `submit_turn_external_content_manifest`。清单完整性由宿主作证；Beetle 核对已知回执、跨轮回放 owner 与工具观察。缺失或冲突时，视觉人格成长和无来源文本学习保持关闭。
5. 若让 Beetle 自主判断什么值得记，先以 `authorize_visual_inference` 授权另一推理接收方，再以 `infer_visual_for_memory(input_id, client)` 调用 `BeetleVisualInferenceClient`。Beetle 生成推理提示并校验结果；宿主桥接层只把媒体发给获授权的接收方。`memory_worthy=false` 的普通瞬时画面不会直接晋升。宿主不能提交最终分类、事实或记忆决定。

关闭相机或系统撤权时调用 `revoke_visual_source`（或 `revoke_all_current_visual_sources`），并停止在宿主 Provider 上下文重放旧画面及受其影响的回复。`clear_perception_session` 清除会话内媒体。面向用户的记忆管理使用 `list_visual_memory`、`read_visual_memory_media`、`forget_visual_memory` 和 `forbid_visual_source_memory`，宿主在展示或调用前验证用户身份。默认 `export_memory_space` 只带受治理视觉语义，不带图像字节；明确允许私有媒体导出时才用 `export_memory_space_with_visual_media`。`import_memory_space` 对精确空间、归档 root、墓碑、撤权、来源禁记和当前保存上限做校验，再原子替换。当前 Store 不能导入或打开 v0.14.0 写入的 Store。

以上是 SDK 接入合同。本仓没有替宿主配置真实摄像头、Provider 适配器或下游界面。

## 7. 显式注入 LLM 后维护

`MemoryRuntime::maintain` 面向已经配置 LLM client 的宿主。通用 adapter 会拒绝 maintain，因为它不能替应用擅自决定 LLM/HTTP 边界。

```rust
let capabilities = runtime.capabilities();
if capabilities.lifecycle.maintain_lightweight.visible {
    // 在拥有 LLM injection 的宿主路径里调用 runtime.maintain(...)。
}
```

## 8. 提交记忆候选，不直接改存储面

宿主应该提交候选事实或受治理证据，由 Beetle Memory 判断能不能写、写到哪个记忆面。
这样 SDK、HTTP、gateway、后续任意宿主都会走同一套记忆治理合同。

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
            reason: "运行时门禁接受了这条显式用户陈述".to_string(),
        }),
    }],
})?;
```

如果 post-turn LLM 服务暂时不可用，`finalize_turn` 仍会先提交会话，并原子建立 exact `PostTurnGovernanceJob`
governance intent。durable intent 是恢复真源，wake signal 只是一条可丢失提示。

生产宿主使用官方网络模型执行器时，必须为 `bm-entry` 启用 `governance-model-client-std`，并与 `bm-sdk` 使用同一 profile。例如同仓桌面嵌入接入：

```toml
bm-entry = { path = "crates/entry", default-features = false, features = ["profile-desktop-macos-embedded-sdk", "governance-model-client-std"] }
```

`bm_entry::entry_governance_model_client_compiled()` 可核对编译能力。只配置 endpoint/model/Key 不会补上缺失的编译能力；未编译执行器时，官方服务返回能力不可用并保留任务，不向 Provider 发请求。前面的离线示例刻意没有启用或调用模型，不代表已完成语义学习。生产仍复用宿主唯一的 `GovernanceBindingSource` / `GovernanceCredentialResolver`，不创建第二套模型配置。

生产宿主应把官方 `bm-entry::MemoryLearningService` attach 到已有
`Arc<MemoryRuntime>`。service 只消费 SDK-owned `MemoryLearningEngine`；bounded discovery、
reconciliation、lease/CAS fencing、当前 transcript/subject/privacy 准入、最小 Provider 外发、
候选严格验证、retry classification、memory mutation 与 terminal receipt/audit closure 全部只由
Engine 拥有。只有 Store、Subject Registry 与 MemorySpace authority 完全一致的其他 Runtime 才能
attach。Credential 或 Provider 变化必须使用 typed notification 重新读取同一份宿主配置真源；
raw credential 永不持久化。

宿主不得自行 claim job、运行 governance transition、拼装 memory mutation，也不得维护第二套
queue/worker/retry policy。Operator 与 attachment status read 必须携带 SDK 铸造的 typed inspection authority；
无权或跨主体请求必须在返回 job identity 或 reason detail 前失败。0.11.2 源码只接受 Store v16，对 v15 及更早 schema
只读拒绝；可丢弃的开发 Store 由 owner 明确重建。Runtime 不自动删除真实数据，也不提供自动迁移或兼容 reader。

已提交授权回合的传输重试必须提交完全相同的 request 和封存能力。SDK 校验 Store 私有原始输入承诺；任务已存在时只返回原任务标识，不创建新工作。缺任务只在当前 producer／来源授权和精确 Store 前置条件下恢复。撤权 producer 可读取已完整登记回合的最小历史回执，但不能准入新回合或恢复缺项；原文 Mask／DeleteRaw 后拒绝重放。

`project()` 返回的 `MemoryProjectionReport.audit` 是投影诊断真源，包含 source plane、selected ids、
section chars、source/render budget、scope 和 private gate decision。宿主可以展示这些字段，
但不能读取 store internals 后自行解释 projection。

需要主动执行保守压缩时，调用 `MemoryRuntime::run_retention_compaction()`。该入口只运行 SDK-owned
hygiene / factual evidence metadata compaction / runtime skill governance，并在 report 中声明
`host_direct_deletion_allowed=false`；宿主不能因配额压力删除已接受记忆。

## 9. 管理已接受长期记忆

用户后续要求查看、纠正、删除、遗忘或限制长期记忆时，宿主应调用长期记忆控制面。宿主可以负责自然语言理解和 UI 展示，但不能在自己的本地 DB 里维护一套 shadow memory。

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

宿主不能通过 `LongTermMemoryDraft` 声明确认。普通 create、upsert、extraction、
Adapter metadata、citation 和 observer log 都保持未确认。每次显式
`MemoryLongTermMutation::Correct` 都会生成不可变 typed correction evidence，即使
replacement 正文没有变化；confirmation 是另一份证据，只有 exact actor 在当前
`SubjectRegistry` 中是 active `HumanUser` 时，SDK 才会增加 typed human-confirmation
evidence。`AgentPersona`、`SystemGovernor` 或 suspended human 发起的纠正仍未确认。
两类 evidence 都精确绑定 MemorySpace、actor、predecessor/successor、时间和同事务
control revision；`Supersede` 会清除 confirmation，不把它转移给另一个 owner。

### Adapter V2 持久 mutation 结果

Adapter V2 为 `Write`、`LongTermMutate` 与 `LongTermPolicy` 提供 Store-owned durable operation receipt。
首次成功执行返回带 receipt 的 `Accepted`；相同 operation identity 与相同 canonical
intent 的重试返回带同一 receipt 的终态成功 `Replayed`，不会追加第二次 effect、revision、
audit 或 event；同 identity 对应不同 intent 则 typed conflict。

durable `Write`、`LongTermMutate` 与 `LongTermPolicy` 必须由 transport 调用方提供稳定、非敏感的 idempotency
key；Adapter 在持久化前对它做哈希，缺 key 时直接拒绝，不会代填一个响应丢失后无法复现的
一次性 identity。Adapter V1 只接受读取。其它 V2 mutation 被明确标为 non-durable，或由独立
domain receipt 拥有；调用方应同时读取 Adapter capability report 与 SDK mutation inventory，
不能假设全局 exactly-once。receipt 会一直 pinned，直至 Store 容量耗尽；容量不足时整批 fail
closed，绝不静默驱逐旧 receipt。

`forget_by_query` 这类批量遗忘必须先 dry-run preview，再带 confirmation token 执行。`MemoryLongTermPolicyRequest` 用于“以后不要记这类事情”或暂停某个 scope 的未来长期记忆更新；policy 不 retroactively 删除已接受记录。

0.11.2 中，Transcript raw delete/mask 会原子撤回派生事实证据和 facet/graph 关联。accepted fact 及独立有效证据保留，删除事实仍走 `mutate_long_term_memory`。禁记规则通过 `list_memory_governance_policies` / `get_memory_governance_policy` 查询，再用 exact policy ID/revision 与稳定 operation ID 恢复；多个 Agent 共享 HumanUser actor 不会共享禁记规则。运行时 Skill 的 edit/retire 只管理 procedural memory 中的 runtime skill，不是普通长期记忆管理面；retire 追加 terminal revision 并保留 lineage，不物理删除 owner。

## 10. 宿主回合生命周期

完整 SDK 宿主回合只走一条 public path：

1. 打开 `MemoryStoreHandle`，并通过 `MemoryRuntime::builder().store(...)` 注入；persistence engine、raw transaction 和 writable store trait 不是公开 runtime path。
2. 用稳定的 owner、agent、channel、conversation id 构建 `MemoryIdentity` 和 `MemoryScope`。
3. 用 `MemoryWriteRequest::Candidates` 提交事实候选。调用方自写的流程及改投程序性目标会被拒绝；真实执行证据通过 `finalize_turn` 进入受治理的程序性学习。
4. 需要 transcript governance 时，通过 canonical turn 语义 finalize 当前回合。
5. 用 `recall` 和 `project` 生成模型上下文；宿主不自己拼 memory plane。
6. 用 `inspect` 提供运维可见性和安全恢复上下文。
7. 替换或发布闸口走 typed memory-space export、直接同 scope import 和 replay。

0.12.0 须按交付顺序填入 `CanonicalTurnDelta.assistant_messages`。例如，取消的回合可包含一条完整消息，以及末尾已结算的中断已交付前缀：

```rust
use bm_sdk::{TranscriptAssistantMessage, TranscriptInputMessage};

let assistant_messages = vec![
    TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant("第一段回复。")),
    TranscriptAssistantMessage::interrupted_delivered_prefix(
        TranscriptInputMessage::assistant("第二段回复已交付的部分。"),
    ),
];
```

此回合将 `delivery_status` 设为 `Cancelled`，并把这些消息作为 canonical delta 的一部分交给 `finalize_turn`。`Delivered` 只接收完整消息；`Cancelled`、`UpstreamFailed` 和 `IncompleteStream` 最多允许末尾一条中断已交付前缀。超过 16 条或单条正文超过 4 KiB 时拒绝整个回合。同一回合重试须复用原 turn id 与完整 canonical payload，不得从剩余流式缓冲重建。

`fixtures/sdk-host-readiness/` 里的 generic host fixture 与 Beetle-derived fixture 走同一条路径。Beetle-derived 数据只是当前合同的 host evidence，不是 SDK 特殊分支或兼容分支。

## 11. Archive Import 与 Replay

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

公开恢复不接受自由拼装的 continuity snapshot。source 与 target runtime、request 和 opaque archive root 必须在 replacement 前声明完全相同的 `MemoryArchiveScope` 与 private-material policy。

Archive root 是可携带的 integrity report。调用方应检查 schema id/version、精确 scope、private-material policy、JSON/event count 与 byte count，以及 canonical `closure_sha256`。Import 会在任何 backend mutation 之前重算该 root，并只原子替换声明的 scope。bootstrap/full continuity mode 只属于内部 Soul-recovery bundle。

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

Operator inspect 是 selected id、plane evidence、capability visibility、deferred governance queue、
lifecycle diagnosis 和 safe action 的支持路径。宿主 UI 可以展示这个 report，但不能从私有 store 文件推断写入决策、replay 状态或 projection 内容。

## 12. 宿主禁区

宿主禁止：

- 直接写 memory plane 文件；
- 在 `MemoryRuntime` 外决定 plane routing；
- 维护第二套 long-term extraction、subject、soul、private garden 或 procedural write policy；
- 读取 store internals 后自己拼 memory projection；
- 把 Beetle、IDE、Ollama 或设备通道当成内核 source kind；
- 吞掉 deferred governance job，或用宿主自有语义重试；
- 为兼容旧字段污染当前 SDK 合同。

## 13. 暴露 UI 或工具前检查能力

```rust
let catalog = runtime.capabilities();
if catalog.adapter.http.visible {
    // 当前 profile/policy/privacy 组合可以暴露 HTTP。
}
```

不要因为 crate 能编译就暴露某个协议或操作。Capability catalog 才是运行时真相。

## 14. 建议宿主测试

集成项目至少增加一个 smoke test：

1. 通过 `MemoryStoreHandle` 打开选定 backend。
2. 通过 `MemoryRuntime::builder().store(handle)` 构建 `MemoryRuntime`。
3. 写入一条 `MemoryWriteCandidate`，检查 governance report。
4. 在维护不可用时 finalize 一轮 turn，验证 deferred job。
5. 检查 `deferred_governance_report()` 和 `inspect.deferred_governance`。
6. 从另一个 chat 召回或投影 candidate 写入的记忆，并检查 `MemoryProjectionReport.audit`。
7. 调用 `run_retention_compaction()`，确认不授权宿主删除已接受记忆。
8. 导出 opaque archive，将其导入具有完全相同 typed scope 与 policy 的 runtime，并检查 governed archive root。
9. 对替换后的 scope 运行 operator inspect 和 replay。

历史 [0.9.0 源码说明](release-notes-0.9.0.md)记录了保留 Store v14 的投影变更。0.11.2 源码要求 Store v16，不能把历史“不必重建”结论套用到本次 clean break。
