# 存储后端

私有 `bm-sdk` persistence kernel 拥有记忆持久化。集成方通过 `MemoryStoreHandle` 选择 backend 和容量姿态；不定义 memory table、event lineage、snapshot envelope 或 repair 语义。

## Backends

| Backend | Constructor | 适用场景 | 约束 |
| --- | --- | --- | --- |
| In-memory | `StoreBackendConfig::in_memory(profile)` | 测试、示例、短生命周期宿主、ESP compact smoke 路径 | 进程内易失状态 |
| File | `StoreBackendConfig::file(root, profile)` | Linux device、desktop host、轻量 standalone deployment | ESP profile 拒绝 |
| SQLite | `StoreBackendConfig::sqlite(path, profile)` | 需要持久化 indexed storage 的 Linux device/desktop/server host | 需要 sqlite-capable profile/store feature；ESP profile 拒绝 |
| Embedded (易失) | `StoreBackendConfig::embedded(profile)` | ESP 和小容量设备的进程内易失模式 | 使用 embedded capacity budgets，断电不落盘 |
| Embedded (Flash 持久化) | `StoreBackendConfig::embedded_persistent(root, profile)` | ESP LittleFS 等 MCU Flash VFS 持久化运行 | 遵循 31 字节相对路径预算，无 `canonicalize`/`flock`，blob 按需读盘、事件日志流式追加 |

## 打开 Store

```rust
use bm_sdk::{MemoryStoreHandle, ProfileId, StoreBackendConfig};

let profile = ProfileId::ServerLinuxMemoryGateway;
let store = MemoryStoreHandle::open(StoreBackendConfig::sqlite(
    "/var/lib/beetle-memory/memory.sqlite3",
    profile,
)?)?;
let open_report = store.open_report();
```

启动诊断里要保留 `StoreOpenReport`。它包含 schema 与 repair finding，operator 需要在 runtime 接受写入前看到这些信息。

## Repair Policy

`StoreRepairPolicy::ReportOnly` 是默认策略，适合诊断和 release gate。只有当 runtime 允许在 schema 和 snapshot 检查通过后执行安全修复时，才使用 `StoreRepairPolicy::RepairSafe`。

```rust
use bm_sdk::{StoreBackendConfig, StoreRepairPolicy};

let config = StoreBackendConfig::file("/var/lib/beetle-memory", profile)?
    .with_repair_policy(StoreRepairPolicy::ReportOnly)
    .with_fsync(true);
```

## 0.12.0 Schema 准入：Store v17

0.12.0 源码只接受 Store v17。有序助手消息、逐条结算状态、精确 turn 身份、Session shadow、transcript attrs/aux、host ref label 与索引按同一受治理闭包校验。`DeleteRaw` 在该闭包中清除受影响原文及依赖的 session summary 文本。打开 Store v16 必须明确失败：不兼容读取、不自动迁移、不双写，也不静默建立替代 Store。完整旧 Store 只能由匹配的旧源码 tag 读取；数据过渡须由 owner 另行决定。Archive import 不承担 schema migration。详见 [0.12.0 源码发布说明](release-notes-0.12.0.md)。

## 历史 0.11.2 Schema 准入：Store v16

0.11.2 只接受 Store v16，长期记忆 immutable material v6、control revision v4。Canonical turn 持久保存事实来源入场顺序，长期记忆 owner 保存控制屏障和 transition basis。禁记规则通过精确 identity/revision 与 operation receipt 原子绑定；Transcript 撤源在同一事务更新事实证据及受治理索引。Adapter V2 仍为 envelope 版本，但 policy 请求与响应合同已变化，所有 Beetle crate 必须使用同一源码 tag。

Store v15 及更早格式只读拒绝，不提供 automatic migration、不偷偷创建空库。本发布不迁移或删除真实数据；开发使用新的合成 Store。回退需要旧源码 tag 和匹配的完整旧 Store，archive import 不是 schema migration。

## 历史 0.10.0 Schema Admission：Store v15

0.10.0 源码只接受 Store v15。新增必填方法来源、任务贡献、人格来源复审合同：post-turn input/evidence V3、method material V4、application ledger V3、semantic job/scope index/receipt V4、projection receipt V2、Soul schema 2、source-dependents schema 2 和 reconciliation checkpoint schema 2。长期记忆 material v5 与 Adapter V2 不因本阶段变动。

打开 Store v14 或更早数据库时只读拒绝，不自动迁移、不自动创建替代空库。所有验证使用合成 Store；真实数据未删除或迁移。InMemory、File 和 SQLite 共用原子 owner/material/head/来源/receipt/audit 校验与受预算约束的依赖读取；缺失来源或不完整状态要求修复，不能重新算 digest 冒充合法性。

## 历史 0.9.0 Schema Admission

0.9.0 源码沿用 0.8.0 的 Store v14，从 0.8.0 升级本身不要求迁移或重建数据。0.7.0 的 Store v13 及更早格式仍按既有 clean break 拒绝，不提供迁移、兼容 reader 或自动另开空库；拒绝旧库时不改写原有字节。

Store v14 把持久 producer revision、当前主体有效性、精确受治理来源依赖、执行／方法贡献和有界重算 checkpoint 纳入原有原子 mutation／receipt／audit 闭包。Procedural evidence/job/index/ledger/receipt 使用 V2，Agent Tool material/head 使用 V3，Runtime Skill owner record 使用 schema 2；未改变的长期记忆 material 仍为 v5。重开检查相同闭包，包括 checkpoint 发布回执和保留的贡献引用；缺失或矛盾权威必须修复，不能靠重新计算 digest 取得信任。容量阻断持续保留，直到显式获权恢复。这些变更不扩大 backend/profile 投影支持。

## 已发布 0.7.0 Schema Admission

0.7.0 源码只接受 Store v13 与 immutable long-term material v5。Store v13 保留 semantic Post-Turn Governance Job V3 与 immutable binding closure，增加 subject-owned Agent Tool experience material/manifest、procedural evidence/job/receipt/application ledger、protected signing authority 与受治理 Runtime Skill dependency。File、SQLite 与 in-memory admission 在每个事务验证 typed post-image，reopen/snapshot import 验证完整 owner/dependency closure。Canonical Session/Transcript 原子 intake 保留 exact turn digest。

不提供 migration API、compatibility reader、双写或 automatic migration。Store v12 及更早代、partial v13 state、孤儿 owner/dependency 与 foreign schema 均 fail closed。可丢弃的旧开发数据由其 owner 明确重建，本版本不自动删除真实数据。公开 archive export/import 不是 schema migration，也不能搬运 signing authority 或复活 protected Runtime Skill owner。

## File Path Budget

logical store key 不是 filesystem path。file backend 会按 profile 的 `StorePathBudget` 把 logical key 映射到受限 physical address：短 digest 文件名加 sidecar key index。`list_*_keys`、snapshot export/import、replay 和 delete 仍然只暴露 logical key。

不要把 transcript ID、conversation ID、attr ID 或 host ref 直接编码进文件名。平台差异化的 filename / relative-path budget 属于私有 `bm-sdk` persistence kernel，不属于 adapter crate。

## Capacity And Key Budget

`StoreRuntimeBudget` 由 Beetle Memory 编译，并在打开 backend 前转换成 `StoreCapacityBudget`。预算覆盖 KV、blob、snapshot、event count、logical namespace/key bytes、event record key bytes，以及独立的 export/import byte limit。

所有 backend 执行同一套预算合同。超长 logical key、event record key、snapshot import、export 或累计 blob 超限时，必须返回结构化 `store_budget_exceeded`；backend 不能截断 key，也不能静默丢记忆。

## Ownership Rules

允许：

- 选择 backend type、data path、fsync 和 repair policy。
- 读取 `StoreOpenReport`、`StoreRepairReport`、lifecycle report 和 operator diagnosis。
- 使用 `MemoryRuntime::export_memory_space` / `import_memory_space` 和精确 `MemoryArchiveScope` 做原子 archive replacement。

不要这样接入：

- 绕过 `MemoryRuntime` 写记忆状态。
- 定义另一套 memory schema 或 snapshot envelope。
- 在 adapter crates 里添加第二套 store 实现。
- 给 ESP profile 启用 sqlite。
