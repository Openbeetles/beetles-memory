# 回放与归档

Replay 和受治理 archive 是验证与连续性工具。它们不替代正常的 write、recall、project 或 maintain 路径。

## 受治理的 Memory-space Export And Import

```rust
use bm_sdk::{
    MemoryArchiveScope, MemorySpaceExportRequest, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy,
};

let scope = MemoryArchiveScope::subject(
    runtime.memory_space_id(),
    runtime.subject_id(),
)?;
let private_material_policy = MemorySpacePrivateMaterialPolicy::ExcludePrivate;
let exported = runtime.export_memory_space(MemorySpaceExportRequest {
    scope: scope.clone(),
    private_material_policy,
})?;

let imported = runtime.import_memory_space(MemorySpaceImportRequest {
    scope,
    expected_private_material_policy: private_material_policy,
    archive: exported.archive,
})?;
```

request scope 必须与 runtime 当前挂载的 `(memory_space_id, mounted_subject_id)` 精确一致，archive 也必须声明相同 typed scope 与 private-material policy。三者在任何 store read、import planning 或 replacement 之前完成校验。Continuity snapshot 只作为 Soul recovery 的内部载荷，不再是 SDK 公开传输格式。

同一范围导出后如果又追加了聊天原文，回导旧归档会返回 `MemorySpaceImportConflict::TranscriptTurnsOmitted`，其中包含目标范围和被省略的轮数。目标保留现有记录，可在取到包含这些回合的归档后重试。整包导出和回导分别受当前 profile 的单次字节与条目预算约束。

### SQLite 流式导出与新库恢复

同一主体积累了大量事件时，可将归档分片写入绝对路径。回调收到已处理的事件数，返回 `ControlFlow::Break(())` 可取消。使用新的目标文件名，成功返回时文件已完整发布。

```rust
use std::{ops::ControlFlow, path::Path};
use bm_sdk::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};

let scope = MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id())?;
let policy = MemorySpacePrivateMaterialPolicy::ExcludePrivate;
let request = MemorySpaceExportRequest { scope: scope.clone(), private_material_policy: policy };
let archive = Path::new("/data/exports/subject.bm");
let saved = runtime.export_memory_space_stream(request, archive, |_| ControlFlow::Continue(()))?;
let restored = runtime.restore_memory_space_stream_to_new_sqlite(
    scope, policy, archive, Path::new("/data/restored.sqlite3"), |_| ControlFlow::Continue(()),
)?;
assert_eq!(saved.sha256, restored.sha256);
```

事件、治理文档和显式媒体分帧读写，每帧须满足当前 profile 的操作预算。源库在导出期间提交变更会使本次发布返回冲突，重新发起导出即可。需要视觉材料时，使用 `export_memory_space_stream_with_visual_media` 并指定私有主体范围与 `IncludePrivate`。目标目录需支持同卷硬链接及私有暂存。恢复成功后可用 `MemoryStoreHandle::open` 打开新库。

要把同一文件应用到已挂载的 SQLite 范围，调用 `runtime.import_memory_space_stream(scope, policy, archive, on_progress)`。在 Store v37 WAL 安全流式导入下，SDK 在同卷私有暂存目录中验证归档并准备目标范围，随后在单笔 SQLite 写事务内原子替换该范围，同时完整保留兄弟主体与受保护的本地记录。读取期间目标出现并发提交、归档省略目标已有原文或回调取消时，原范围保持不变。

按会话导出时，将上一页返回的游标原样传回同一操作，沿用相同的会话、权限、视图和页大小。首次请求后的追加留到下一次导出；撤源会使旧游标失效，此时应重新开始。

## Replay Inspection

```rust
use bm_sdk::MemoryReplayRequest;

let replay = runtime.replay(MemoryReplayRequest {
    chat_id: "chat-1".to_string(),
    limit: 32,
})?;
```

Replay 用来解释历史 continuity state，适合 inspection、archive validation 和 release gates。

## Redacted Transcript Replay

Conversation Transcript replay 是 Memory Evidence System 当前的 evidence-facing replay surface。它和现有 `MemoryReplayRequest` 分开：后者仍是基于 legacy `chat_id` scope 的 turn-ledger inspection surface。

Transcript replay 合同使用 `ConversationKey`：

```rust
pub struct ConversationKey {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
}
```

发布面 replay 视图：

| View | 消费者 | 边界 |
| --- | --- | --- |
| `RawOwnerOnly` | Runtime-owned governance 和 repair path | 仅内部使用，不是普通宿主或模型 payload。 |
| `ModelContext` | 面向模型的 projection | 经过预算和隐私过滤，不含 backend trace、operator-only audit 或 raw tool payload。 |
| `HostUi` | 宿主展示面 | 只返回已脱敏 conversation evidence，不暴露 private garden、inner-life 或 soul-private raw material。 |
| `OperatorAudit` | 诊断与合规检查 | 默认返回结构化原因、ref 和 audit marker，不返回完整 raw content。 |
| `Export` | 受治理归档与可携带性 | 受 `MemorySpacePrivateMaterialPolicy`、profile、permission 和 retention policy 控制。 |

删除或 mask raw transcript content 时，report 必须把 downstream impact 和已接受的 long-term、shared factual、procedural、private、soul-related memory planes 分开说明。Lifecycle report 通过 SDK 的 operator-audit view 暴露 host refs，因此 internal/model-only refs 和 raw labels 在离开 runtime 前会被脱敏。Redacted replay 必须 fail closed：某个视图不能证明字段可见时，返回 redaction marker 和 audit reason，而不是 raw content。SDK runtime consumer 会优先使用 transcript-backed evidence，而不是 legacy session shadow；transcript 被 mask 或 legacy alias 不可信时，不会再从 `SessionStore(chat_id)` 回填原文。

SDK transcript replay/export request 通过 `cursor`、`next_cursor` 和 `has_more` 支持有界分页。Host ref visibility 会按 view 执行，host ref 的 `label` 只在 owner 允许视图中保留，其他视图会做字段级脱敏，并在 redaction report 中记录 `HostRefLabel`。

Conversation discovery 与 navigation 统一使用四个 host-neutral SDK surface：`MemoryRuntime::list_conversations`、`query_transcript_timeline`、`search_transcripts` 和 `query_transcript_activity`。Catalog 只列 Memory-owned、已经包含 governed evidence 的 conversation；宿主空白 draft 不是 transcript conversation。Timeline 接受 `TranscriptTimelineAnchor::{Latest, Before, After, Around, AroundSequence, FirstVisibleInRange}` 并保持页内 turn 按 sequence 正序。Search 返回受治理 excerpt 与 durable `TranscriptAnchor`，宿主可把它交给 `Around` 回到同一 evidence location。日历跳转必须把明确的 canonical UTC 半开区间交给 `FirstVisibleInRange`；Memory 不猜测“最近时间”窗口。Activity 计算 bounded UTC ranges，并返回可见 count 与首末 anchor 进入同一 timeline。

CTQ1 continuation value 统一为 Store-owned opaque `TranscriptQueryCursor`。宿主不得解码、铸造、签名或注入 cursor secret authority。Runtime validation 绑定 operation、exact MemorySpace、mounted subject、filters、view、query digest、方向/anchor、Store incarnation 与 owner/index generation；每一页都重新校验 current capability、lifecycle、privacy 和 disclosure。篡改、跨主体/conversation/query 复用、过期、Store replacement 或 stale owner/index generation 均 fail closed。现有 forward replay/export cursor 保持当前 bounded surface，但不能代替 conversation catalog 或 timeline。

`HostUi` 只是 host-presentable redacted disclosure view，不是聊天面板、history manager、分页方向、index owner 或 authorization capability。Catalog/timeline 受 `transcript_replay` 控制；indexed search/activity 分别受 `transcript_search` 与 `transcript_activity` 控制。Platform capability snapshot 以 `beetle-memory.platform.capability.v8` 暴露它们。

日期导航由宿主按用户 IANA timezone 把本地日期转换成 UTC `[start_inclusive, end_exclusive)`。Memory 只接受 canonical range，不猜测或持久化宿主时区。DST 本地日可能为 23 或 25 小时，宿主不能固定增加 86400 秒。Search/activity hydrate canonical turn 后重新执行请求 view；masked/raw-deleted material 的可见结果必须 exact-zero，也不能 fallback legacy archive search 或宿主自建 index。

已发布 v0.7.0 在 Store v13 下保持 CTQ1 的 InMemory/File/SQLite 原子 head/catalog/time/search closure；0.8.0 使用 Store v14 并保留这些合同。旧 Store generation 不提供 compatibility reader 或 migration path；开发数据必须明确重建。Repair/archive closure、private authority exact-zero 与严格回归证据继续是发布门禁。该结论不表示真实数据处理、crates.io/托管 Release 或运行时/UAT 已执行。

0.7.0 的 turn intake 修复保留不同回合的相同正文；message identity 绑定 conversation owner、subject、turn 与 ordinal，而不是有界 Session 计数。同一 turn 精确重试保持幂等，修改 canonical payload 则冲突。该修复不改变 Store schema 或 replay cursor，不重建旧代码漏记的消息，也不执行数据迁移。提交前的协议历史归一化见 [API 合同](./api.md#memory-evidence-system)。

Transcript attrs 会跟随 target turn/message 一起 replay。`TranscriptAttrEnvelope` 只用于模型用量、latency、retry status、附件摘要、provenance 标签等轻量 metadata；它不替代宿主拥有的 task、capability call、artifact、human gate、file workspace 或 governance command/report 本体。`HostUi` 只看到 HostUi-visible attrs，`ModelContext` 只看到 model-context attrs，`Export` 只看到 export-visible 且 `export_allowed=true` 的 attrs。Profile budget 可以裁剪每 turn/message 可见 attrs，并在 `TranscriptRedactionReportItem` 中用 `AttrValueBudget`、`attr_id`、`attr_key` 记录；当裁剪来自 profile ceiling 时，replay audit 也会记录 `ProfileBudget`。

`HostUi` transcript replay 由 SDK `transcript_replay` capability 控制。桌面和 embedded SDK 宿主可以提交 transcript turn 后，把同一个 conversation 读回给 UI 展示；这不要求打开 `MemoryRuntime::replay`、仅开发验收的 `nonproduction-replay-harness`、raw owner replay 或 deep inspection。

`TranscriptLifecycleReport.derived_memory_refs` 可以作为下一步长期记忆控制的 target 来源。比如 raw transcript 被 mask 或 delete 后，report 会列出受影响的 `DerivedMemoryRef`；宿主或 operator 若要撤销某条 accepted long-term memory，应把对应 `DerivedMemoryRef` 传给 `MemoryLongTermTarget::TranscriptDerivedRef`，再调用 `MemoryRuntime::mutate_long_term_memory`。Transcript lifecycle 不会自动删除 accepted long-term fact 正文。0.11.0 会原子撤回失效事实证据与 facet/graph 关联，程序性记忆及 Soul 的依赖继续由各自来源治理处理。current/as-of recall 与 projection 不能复活撤回来源，独立有效证据仍可使用。

## 受治理的 Archive Replacement

替换同一个精确 typed memory-space projection 时，使用直接同 scope import：

```rust
use bm_sdk::{
    MemoryArchiveScope, MemorySpaceExportRequest, MemorySpaceImportRequest,
    MemorySpacePrivateMaterialPolicy,
};

let scope = MemoryArchiveScope::subject(
    source_runtime.memory_space_id(),
    source_runtime.subject_id(),
)?;
let private_material_policy = MemorySpacePrivateMaterialPolicy::ExcludePrivate;
let exported = source_runtime.export_memory_space(MemorySpaceExportRequest {
    scope: scope.clone(),
    private_material_policy,
})?;

assert_eq!(&exported.archive.root().scope, &scope);
assert_eq!(
    exported.archive.root().private_material_policy,
    private_material_policy,
);

target_runtime.import_memory_space(MemorySpaceImportRequest {
    scope,
    expected_private_material_policy: private_material_policy,
    archive: exported.archive,
})?;
```

source 与 target runtime 必须暴露完全相同的 `MemoryArchiveScope`。request scope、archive root scope 与 private-material policy 会在 replacement 前精确校验。Import 会在任何 backend mutation 之前重算 canonical archive root，并且只原子替换该 scope。

`ExcludePrivate` 会按受治理 owner closure 成组排除 private material。policy 不一致、dependency closure 不完整、root 不一致或 scope 不一致时，都会在任何写入前 fail closed。Opaque archive 不公开 payload；调用方通过 `GovernedScopeArchiveRootV2` 读取 schema、精确 scope、policy、JSON/event count 与 byte count，以及 canonical `closure_sha256`。

Runtime Skill record 及其 scope manifest 是受保护的本地 procedural owner。无论请求哪一种 private-material policy，公开 memory-space archive 都不携带其 raw record 或权威 event。Import 必须精确保留 Store 内已有的本地 Runtime Skill owner，不能把 Runtime Skill 克隆到其他 Store 或 subject；受控 full-snapshot recovery 仍由独立的 owner-only 机制负责。0.8.0 同时排除内部 procedural source/job 审计事件：import 保留目标已有的受保护审计，并原子记录本地产生的来源变化，不移植源 Store 的审计权威。

0.8.0（Store v14；v0.7.0 为 v13）恢复现有 Transcript 的完全相同公开投影时，会保留本 Store 的真实记录及本地学习证明，不向新 Store 导入证据或 producer 权限。归档省略本地保留学习来源时返回 typed `MemorySpaceImportConflict::ProtectedTranscriptSourceMissing`；现有同一回合不一致，包括以旧正文覆盖 `RawDeleted`，返回 `ExistingTranscriptDiffers`；两者都保持全库不变。归档须保留目标的当前来源投影；确需撤回来源时先显式调用 Transcript lifecycle，并使用符合当前终态的归档。Import 不暗中执行永久学习撤回。没有学习证据或保留学习引用的普通 Transcript 省略项仍按原 scope replacement 处理。public-only 替换保留其他主体共用的 cursor keyring；完整 Transcript 恢复会生成新的 cursor incarnation。

当 memory-space storage 中存在 transcript evidence 时，`ExcludePrivate` 会把 private transcript material 及其依赖的 `conversation_transcript_attr`、`conversation_transcript_derived_ref` 等 export-visible index 作为一个经过验证的 closure 成组排除。Archive diagnostics 必须保留 raw transcript、redacted transcript slice、accepted memory planes、derived refs 和 opaque host refs 的分层。宿主对象 payload 不由 Beetle Memory 导出；只有在请求 view 允许时才携带 `HostOpaqueRef` metadata 和 relation。`RedactedTranscriptSlice` 会报告 message、attr 和 host-ref redactions，让调用方知道哪些内容被省略，但看不到 raw material。`TranscriptLifecycleReport.derived_memory_refs` 是复核从受影响 transcript evidence 派生出的已接受 Memory material 的清单。

Transcript replay 和 archive tooling 可以用 `TranscriptTurnPage` 做有界分页。`MemoryTranscriptRepairRequest` 提供 SDK 层 transcript repair inspection，`TranscriptRepairReport` 会把 Memory-owned derived refs 和 transcript source turns/messages 对齐检查；source turn 缺失、`MissingSourceMessage`、orphan derived refs、corrupt transcript records、mismatched source keys 和 duplicate sequence/cursor evidence 都必须以 fail-closed repair issue 报告，而不是返回看似干净的空影响结果。

Transcript attr repair 也是同一个 fail-closed inspection surface 的一部分。`MissingAttrTargetTurn`、`MissingAttrTargetMessage`、attr source key 不匹配、非法 attr key、超限 attr value、非法 attr visibility、corrupt transcript attr record 都必须报告，不能静默丢 metadata。

Compact profile 可以按 `TranscriptGovernanceBudget` 裁剪 transcript turns、host refs、attrs、redaction report items、lifecycle derived refs 或 repair issues 数量。Replay audit 会在 replay redactions 受预算裁剪时记录 `ProfileBudget`；lifecycle 和 repair report 的列表被裁剪时会设置 `profile_budget_applied=true`。这只是数量裁剪：profile budget 不让 private data 变可见，不跳过 lifecycle audit，也不授权删除宿主业务对象。

### 开放回合隔离、大载荷按需水合与三级撤源

- **开放回合导出隔离**：归档导出与前缀压缩只处理已结算回合（`turn_seq <= last_settled_turn_seq`）。仍处于 `TurnPhase::Open` 的回合可通过 `HostUi` 视图调用 `read_turn_items_page` 实时读取，在调用 `finish_turn` 结算前不会写入归档。
- **双轨 Blob 归档口径**：会话大载荷（`conversation_transcript_blob`）与视觉感知媒体（`perception_media`）分轨统计和导出。私密导出（`include_private = true`、`include_visual_media = false`）会自动携带 `conversation_transcript_blob`，不依赖开启视觉媒体导出。`ExcludePrivate` 会同步排除 `conversation_meta`、`conversation_transcript_turn`、`conversation_transcript_item` 与 `conversation_transcript_blob`。
- **大载荷按需分片水合**：超出内联阈值的长正文或工具输出以独占 `BlobBacked` 形式存储，条目分页先返回有界预览，宿主需要全文时再调用 `read_transcript_blob` 通过 `offset` / `max_bytes` / `has_more` 按需分片读取（HTTP/WSS 传输层自动按包体预算封顶分片）。
- **三级撤源与 `Superseded` 血缘保护**：`DeleteRaw` 与 `Mask` 支持整会话、整回合、单条目三级粒度。单条目 `DeleteRaw` 保留最小 tombstone 壳并物理删除其独占 blob 与词项索引行。删除或屏蔽重新生成的活跃回合（`T2` 替代 `T1`）绝不会复活旧回合 `T1`，删除 `T1` 也会保留最小头壳以维持 `T2.supersedes_turn_id` 血缘完整。

## Harness And Proposal Sandbox

- `bm-replay` 提供 fixture runner、cross-store replay、memory harness gate 和 benchmark gate。
- `nonproduction-replay-harness` 是 fixture 和合同验证的开发验收 feature，不是部署能力、协议表面或宿主 runtime dependency。
- `bm-evolve` 提供 proposal-only sandbox。Proposal 仍需要经过 SDK 写入路径才能改变记忆状态。
- ESP profile 暴露 compact validation；`profile-server-linux-dev-full` 暴露完整 replay 和 benchmark surface。
- `fixtures/sdk-host-readiness/generic-rust-host/` 与 `fixtures/sdk-host-readiness/beetle-derived/` 由 `scripts/check_sdk_host_integration_readiness.sh` 覆盖。

## 验证

```bash
bash scripts/check_replay_sandbox_contract.sh
bash scripts/check_conversation_transcript_substrate.sh
bash scripts/check_release_surface.sh
```
