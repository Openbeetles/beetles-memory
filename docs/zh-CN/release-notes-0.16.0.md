# Beetle Memory 0.16.0 源码发布说明

本次源码发布将持久化代次升级至 **Store v26**（不读取 v0.15.x 及更早代次数据，无自动迁移），并补齐跨会话近期情景连续体、原子批量回合提交、紧凑投影入口、后台治理协作让权及可注入嵌入式闪存 I/O 合同。正式发布身份以完成远端回读的 `v0.16.0` Git tag 为准。

## 主要变更

- **可注入 `EmbeddedStorageIo` 与追加式 `wal.log`（Store v26）**：`StoreBackendConfig::with_embedded_storage_io` 支持宿主注入自定义闪存/VFS 存储实现（`pub trait EmbeddedStorageIo` 定义本身不捆绑 `Send + Sync` 超特征），默认 `DefaultVfsStorageIo` 采用带 CRC32 帧头的单次顺序追加 `wal.log` 与闲时快照压缩。
- **跨会话近期情景连续体（`SubjectWorkingContinuityV1`）**：`finalize_turn` 与 `finalize_turn_batch` 在同一事务内确定性维护受关系作用域门禁约束的主体近期脉络，并在执行 `Transcript` `Mask` / `DeleteRaw` 及 `SubjectSoul` 重置/删除时同事务原子撤源。
- **平级批量提交与紧凑投影入口**：在保持 `MemoryRuntime::project` 与 `finalize_turn` 签名及行为不变的前提下，新增 `MemoryRuntime::finalize_turn_batch(MemoryTurnBatchFinalizeRequest)` 与 `MemoryRuntime::project_brief(MemoryBriefProjectionRequest)`。
- **后台学习协作让权与主体级任务发现**：新增 `GovernanceExecutionPortFailure::Yielded`、`MemoryLearningCycleOutcome::Yielded` 与 `MemoryLearningEngine::attach_subject_wide`，支持宿主在前台繁忙时无损推迟后台巩固（不消耗重试次数、不记故障），并在 `profile-esp-embedded-sdk` 下将回合后巩固合并为单次模型调用。
