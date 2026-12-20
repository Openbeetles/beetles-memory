# 存储后端

私有 `bm-sdk` persistence kernel 拥有记忆持久化。集成方通过 `MemoryStoreHandle` 选择 backend 和容量姿态；不定义 memory table、event lineage、snapshot envelope 或 repair 语义。

## Backends

| Backend | Constructor | 适用场景 | 约束 |
| --- | --- | --- | --- |
| In-memory | `StoreBackendConfig::in_memory(profile)` | 测试、示例、短生命周期宿主、ESP compact smoke 路径 | 进程内易失状态 |
| SQLite | `StoreBackendConfig::sqlite(path, profile)` | 需要持久化 indexed storage 的 Linux device/desktop/server host | 需要 sqlite-capable profile/store feature；ESP profile 拒绝 |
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

桌面应用与透明 Ollama 网关共用配置路径上的同一个 SQLite 数据库。打开已有目录、外来数据库或 schema 不匹配的 Beetle Memory 库时会报错并保留原件。需要新库时，显式选择另一个未占用的数据库路径。

## 挂载状态

`open_report().mount_mode` 给出打开时的状态。已有 SQLite 数据库达到安全水位时，SDK 可用 `ReadOnlyCapacity` 挂载。此时可以读取已获授权的历史，`open_event_id` 只在 Store 实际记录打开事件时返回。释放空间后，通过 `runtime.refresh_runtime_resource_snapshot()?` 更新原 Runtime 的预算，再重试写入。`open_report().repair` 提供本次打开的检查结果。

SQLite v35 将全库检查与离线紧缩放在显式维护入口。可直接对数据库配置调用 `MemoryStoreHandle::verify_sqlite(&config)`，查看 `physical_complete`、`logical_complete` 和 `findings`。需要重建可从权威记录推导的索引时，调用 `MemoryStoreHandle::repair_sqlite(&config)` 并检查返回的 `repaired` 和核验报告。需要清理主文件空闲页并紧缩时，关闭全部句柄后调用 `MemoryStoreHandle::compact_sqlite(&config)`。权威记录缺失或核验未完成时，修复与紧缩都会保留原件。

## 当前源码 Schema 准入：Store v35

当前源码仅接受 **Store v35**（`STORE_SCHEMA_VERSION = 35`），在 [0.16.0 源码发布说明](release-notes-0.16.0.md) 记录的 Store v21 基础上补齐全平面跨化身隔离、物理单真源统一转录、未结单回合原子 `DeleteRaw`、SQLite 显式核验修复与离线紧缩、退役主体与化身擦除、时态记忆图受治理分页、版本清单 v9 增量闭合，以及可注入 `EmbeddedStorageIo` 与追加式 `wal.log`。旧代次 Store（含 Store v34 及更早代次）在打开时只读拒绝，不提供自动迁移或静默重建。

## 历史 0.12.0 Schema 准入：Store v17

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

## 容量与键长限制

Profile 限制逻辑键、单条记录、事务及归档操作的大小。SQLite 还会采样数据库所在的文件系统。安全水位取 8 MiB 与卷总量 1% 向上取整到字节两者中的较大值。可通过 `runtime.runtime_budget().filesystem_headroom` 查看已测得的可用空间、安全水位和可增长字节数。

SQLite 提交成功后，`transaction.budget_report.sqlite` 给出主库净增长、回滚日志峰值，以及两者按分配单元取整后的合计占用峰值。若事务会越过水位，SDK 返回 `store_medium_capacity` 并回滚。释放空间后可刷新原 Runtime 的资源采样，再重试。

## Ownership Rules

允许：

- 选择后端与数据路径。嵌入式 Flash 还可配置 fsync。
- 读取 `StoreOpenReport`、`StoreRepairReport`、lifecycle report 和 operator diagnosis。
- 使用 `MemoryRuntime::export_memory_space` / `import_memory_space` 和精确 `MemoryArchiveScope` 做原子 archive replacement。

不要这样接入：

- 绕过 `MemoryRuntime` 写记忆状态。
- 定义另一套 memory schema 或 snapshot envelope。
- 在 adapter crates 里添加第二套 store 实现。
- 给 ESP profile 启用 sqlite。
