# Beetle Memory 0.15.2 源码发布说明

本次源码发布补齐进程内嵌入式 SDK 宿主的治理协议、生命周期/归档可见性与受控归档字节持久化合同，正式身份以完成回读的 `v0.15.2` Git tag 为准。Store schema 与 0.15.0 / 0.15.1 保持一致（拒绝读取 v0.14.0 及更早代次数据，无自动迁移）。

## 主要变更

- **治理执行绑定支持 Anthropic 协议**：`PostTurnGovernanceProviderProtocolV1`（及 `EntryGovernanceModelProtocol`）新增 `AnthropicMessages` 变体与独立承诺摘要判别字节，配套新增 `PostTurnGovernanceFailureCode::AnthropicContentMissing`，原生支持 `/v1/messages` 治理模型绑定。
- **进程内 Embedded SDK 恢复、受控归档与会话检索**：`*-embedded-sdk` Profile 对进程内宿主放开 `recover`、`export_memory_space`、`import_memory_space` 与 `export_subject_soul`；`profile-linux-device-embedded-sdk` 放开基于 SQLite 索引的 `search_transcript` 与 `transcript_activity`。
- **`MemorySpaceArchive` 受控验签字节编解码**：`MemorySpaceArchive` 新增 `to_verified_bytes(&self) -> Result<Vec<u8>>` 与 `from_verified_bytes(bytes: &[u8]) -> Result<Self>`，在不暴露私有 `StoreSnapshot` 字段的前提下支持落盘备份与跨重启导入，解码时强制重算并校验 `GovernedScopeArchiveRootV2`（含 `closure_sha256`、身份边界与当前 Store schema 代次），任何篡改立即 fail-closed 报错。
