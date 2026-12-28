# API 表面

SDK API 是主要入口。宿主项目应通过 `bm-sdk` 进入，或通过 `bm-entry` 加协议 adapter 进入；不应自行实现记忆 schema、store envelope、replay 格式或 adapter dispatch 规则。

## Store v37 的数据管理

新库使用 v37。遇到格式不匹配请保留原库及其伴随文件，停止写入。SDK 不会自动迁移或清空旧库。重新创建同名主体会分配新化身。请重新挂载，并从当前运行时读取新的对象引用、版本和分页光标。

| 操作 | 调用与结果 |
| --- | --- |
| 删除转录 | 对回合或整个会话请求 `DeleteRaw` 可包含未结单回合。整批须属于获授权的账户和关系。删除生效后原文不可再读，ESP 可分批回收存储。 |
| 回查超限工具输出 | 宿主先保存外部内容并在追加时传入 `external_spill_hint`。首包丢失时，以原操作 ID 重试，用 `read_turn_items_page` 按回合和 `call_id` 定位。仅获授权的 `HostUi` 和 `RawOwnerOnly` 可取回保留的指针。宿主负责外部对象校验和清理。 |
| 撤回视觉记忆 | 调用 `forget_visual_memory(requester, source, operation_id)` 或 `forbid_visual_source_memory(requester, source, operation_id)`。重试保持全部参数一致。检查 `deleted`、`redacted_turns`、`replayed` 和 `receipt`，独立视觉记忆被删除时脱敏回合数可以为零。 |
| 删除证据 | `MemoryEvidenceDocumentMutation::Delete` 使用读取时取得的 `owner`（含 revision）与 `scope`。同名新文档须重新取引用。 |
| 检查记忆图 | 有 `memory_graph_inspect` 能力时调用 `list_memory_graph`。保持视图和过滤条件一致，原样回传 `next_cursor`。冲突后重新分页。`MaintenanceRequired` 表示无法验证，不应显示为空图。 |
| 清理当前主体 | 使用 `erase_retired_runtime_skill` 提交已退役技能的精确 locator。先取 `continuity_capsule_set_digest`，再用 `erase_continuity_capsules` 清理确认过的集合。两个操作都要求自己的操作 ID。 |

退役前通过 `SubjectRegistry::retire_with_relationships` 记录关系并用 `compare_exchange_subject_registry` 提交。宿主在受信边界实现 `RetirementAuthority`，固定授权版本并验证请求和人类确认。用同一 Store 的治理者运行时调用 `inspect_retired_subject_residue`，通过 `plane(...)` 读取选择范围内的计数及阻断状态。向 `erase_retired_subject_residue` 提交相同选择、`authority`、`set_digest`、`result_incarnation` 及操作 ID。删除 Soul 涵盖 Private Garden，须另附关联人类的 Delete 确认。阻断多个 Soul 时整笔无写入，按单代分别重新检查和授权。ESP 不提供这组擦除和图谱检查操作。

SQLite 紧缩通过 `MemoryStoreHandle::compact_sqlite(&config)` 离线执行。调用前须释放全部 SDK 句柄并排除外部 SQLite 连接。紧缩流程会先核验数据库、排空 WAL 帧、原子替换主文件并保持 `physical_store_id` 恒定，同时删除旧 `-wal`/`-shm` 侧文件，最终返回 `SqliteCompactionReport`（`physical_store_id`、`before_bytes`、`after_bytes`、`before_wal_bytes`、`reclaimed_bytes`、`checkpointed`）。若紧缩失败或核验未完成，原数据库文件完整保留。核验范围仅覆盖当前主库，备份、快照、外部对象和底层介质须另行管理。

## 0.16.0 SDK 连续体、批量提交、协作让权与嵌入式存储合同

`v0.16.0` 标签使用 Store v21。当前 `bm-sdk` 0.16.0 工作区使用 **Store v37**（`STORE_SCHEMA_VERSION = 37`，拒绝读取 Store v36 及更早旧代次数据，无自动迁移），提供原生 SQLite WAL（`SqliteJournalMode::{Wal, DeleteStrict}`）与并发只读连接池（`StoreBackendConfig::with_sqlite_journal_mode` / `with_sqlite_reader_pool_size`）、`MemoryRuntime::project_with_options` / `project_brief_with_options` / `project_safe_with_options` 与 `MemoryProjectionOptions` 统一投影选项、`EntryRuntime::builder` 构造器、可注入 `EmbeddedStorageIo`（`StoreBackendConfig::with_embedded_storage_io`）与带 SHA-256 校验的追加式 `wal.log` 及紧凑快照提交、跨会话受关系门禁约束的 `SubjectWorkingContinuityV1`、平级 `MemoryRuntime::finalize_turn_batch` 与 `MemoryRuntime::project_brief` 入口，以及后台治理协作让权（`GovernanceExecutionPortFailure::Yielded`、`MemoryLearningCycleOutcome::Yielded` 与 `MemoryLearningEngine::attach_subject_wide`）。同时完整保留 0.15.2 的有界重试 owner、`PostTurnGovernanceProviderProtocolV1::AnthropicMessages`（`/v1/messages`）绑定、`*-embedded-sdk` 进程内 `recover` / `export_memory_space` / `import_memory_space` 以及 `MemorySpaceArchive::to_verified_bytes` / `from_verified_bytes`。历史 tag 发布说明见[0.16.0 源码说明](release-notes-0.16.0.md)、[0.15.2 源码说明](release-notes-0.15.2.md)、[0.15.1 源码说明](release-notes-0.15.1.md)与[0.15.0 源码说明](release-notes-0.15.0.md)。

## 0.14.0 macOS SDK 视觉感知

本节描述 macOS `bm-sdk` 源码合同；`v0.14.0` 须在 tag 发布并完成远端回读后才能作为发布身份。Store v18 不读取或迁移 v17。接线见[集成文档](integration.md#macos-sdk-视觉感知)及[0.14.0 源码说明](release-notes-0.14.0.md)。

| 阶段 | 公开 SDK 接口 | 合同 |
| --- | --- | --- |
| 能力与来源 | `register_perception_host`、`register_visual_tool_snapshot`、`authorize_visual_source`；`PerceptionCapabilitySnapshot`、`VisualToolRegistrySnapshot`、`VisualSourceAuthorization` | 宿主／设备／来源代次和三态能力明确区分；采集、权限、工具注册与同意归宿主。 |
| 输入 | `submit_visual_input`；`PerceptionInputEnvelope<VisualInput>`、`VisualInput::{Image, FrameStream, Video}`、`VisualTurnPosition`、`VisualCaptureContext` | 相机画面是宿主观察；`HumanUserSharedMedia` 通过 `UserVisualAttachmentBinding` 绑定真实用户消息及附件。提交前用 `CanonicalTurnDelta::planned_input_message_id` 获取规范消息 ID。 |
| 本轮交付 | `project_with_options`（`MemoryProjectionOptions::new().perception_host(&host)`）、`provider_payload().visual_delivery()`、`append_visual_delivery`、`attest_visual_delivery`、`record_visual_provider_response` | 首次与同轮追加包保留来源和顺序。宿主为最终请求字节、媒体、线协议位置与转换作证。SDK 准备交付包本身不等于已发送。 |
| 学习来源 | `prepare_turn_visual_external_uses`、`submit_turn_external_content_manifest`；`TranscriptExternalContentManifestV1`、`TranscriptExternalContentUseV1` | 宿主提交视觉回放、其他外部内容及工具结果的完整类型化清单；Beetle 核对已知回执与 owner。宿主作证不能独立证明不存在未列出的内容。 |
| 记忆决定 | `authorize_visual_inference`、`infer_visual_for_memory`；`BeetleVisualInferenceClient`、`VisualInferenceAuthorization`、`PerceptionRetentionCeiling` | 受治理视觉推理须单独授权接收方；Beetle 判断观察是否值得形成语义记忆，保存上限约束结果。宿主不能提交最终事实或分类。 |
| 撤权与管理 | `revoke_visual_source`、`revoke_all_current_visual_sources`、`clear_perception_session`、`list_visual_memory`、`read_visual_memory_media`、`forget_visual_memory`、`forbid_visual_source_memory` | 撤权使当前视觉与回放失效；宿主验证记忆管理用户身份，并停止在自己的 Provider 上下文重放已撤内容。 |
| 归档 | `export_memory_space`、`export_memory_space_with_visual_media`、`import_memory_space` | 默认导出受治理视觉语义，不带媒体字节。显式私有媒体导出须另行授权；导入原子核对精确空间、来源 root、墓碑、撤权、禁记及当前保存上限。 |

相机采集、发送前敏感画面筛查、去元数据、压缩、无音轨视频准备、最终 Provider 请求组装及各媒体接收方同意归宿主。本仓未配置真实摄像头、Provider adapter 或下游界面。`HumanUserSharedMedia` 保持用户消息身份；宿主相机观察不能暗中改记为用户消息。

Soul 的主体范围成长需要两个不同原始回合的无关系视觉来源，并在本轮有独立的规范用户或运行时文字观察。关系范围视觉只参与该关系的成长；单次画面或视觉模型自己的描述不能单独改变 Soul。

## 0.13.0：主体投影交付

`bm-sdk` 0.13.0 源码版本。

`MemoryRuntime::project()` 仍由 Beetle Memory 编译来源、主体、披露边界和工作约束。`projection.provider_payload().system_memory_block()` 是当前挂载主体的唯一模型交付文本；它以第一人称承载有根据的记忆和当前处境，不把 SDK 内部 envelope、opaque 来源引用、治理数值或设备诊断字段直接呈现给模型。事实内容保留其原语言。`projection.report()` 仍提供安全的诊断、来源和裁剪报告；宿主不得自行重排或重渲染记忆。

设备与资源状态仍是主体世界感知的来源。身份锚点、身体归属、真实设备事实与当前感受分别编译；缺少可信设备身份时不以 `subject_id` 代替。披露边界和工作完整性仍进入模型交付，容不下最低完整语义单元的 `system_max_len` 请求会失败，不返回截断的半份协议。Turn 回执继续绑定最终交付块；宿主须原样注入并核对实际发送内容。

此次调整不改变 Store v17 的持久数据合同。macOS SDK 定向验收与其他平台、真实 Provider 和 GUI 验收分别记录；发布身份以正式 tag 和回读为准。

## 0.12.0：Transcript Commit

`bm-sdk` 0.12.0 使用有序的 `CanonicalTurnDelta.assistant_messages: Vec<TranscriptAssistantMessage>`，每条带 `Complete` 或 `InterruptedDeliveredPrefix` 结算状态；`Cancelled` 回合可保留已结算的助手输出。下文 SDK Transcript 合同列出状态与容量规则；[发布说明](release-notes-0.12.0.md)说明 Store v17 clean break。Store v17 不读取 Store v16。发布身份以对应 Git tag 与远端回读为准。

## 历史 0.11.2：长期记忆控制完整性

0.11.2 使用 Store v16；0.10.0 使用 Store v15，0.9.0 使用 Store v14。没有兼容读取或自动迁移，所有 Beetle crate 必须来自同一源码 tag。

长期记忆分页、持久规则查询/解除、事实撤源和纠正屏障见 [Runtime 操作](#runtime-操作)。0.10.0 引入的生产学习与时间合同继续可用：

- `PostTurnLearningInputV3` 接受有来源的 `MethodLearningInputV1`、`MethodAdoptionEvidenceV1` 和 `MethodTaskEvaluationV1`。可信 producer 的 claims 与 evaluator revision 必须匹配；宿主提交真实事实，Memory 负责提炼、治理、落库和晋升。
- `MemoryRuntime::discover_method_trials(MemoryMethodTrialRequest)` 返回有界 `MemoryMethodTrialReport`，其中候选携带 exact `MethodContentRefV1`。Candidate 可用于显式试用，不作为成熟方法进入普通投影。看到方法、调用成功和任务成功是不同事实；晋升需要真实采用与独立任务评价。
- 已成熟方法通过 `project` 的 `Turn` binding 消费。`projection.report().selection_receipt()` 提供实际交付方法的 `agent_tool_experiences`；调用 `MethodContentRefV1::from_selection(receipt, selection)` 得到与回执主体、空间和精确版本绑定的引用，在真正采用后提交 adoption，并随回合携带同一 `selection_receipt`。无需保留旧 Candidate ID 或构造 SDK 私有 Store owner 类型；引用与投影回执本身均不证明采用或任务成功。
- 人格观察由已签名投影对应的 canonical turn 自动进入官方 `MemoryLearningEngine`，保持主体、generation、来源与矛盾证据。宿主不能提交伪造人格 ledger 或用任务/工具习惯替代人格。合法独立观察进入既有 Soul revision 治理；没有证据则保持 unseeded。
- 来源撤回会拒绝相关方法及派生技能；Soul 使用 `SubjectSoulSourceReadAvailabilityV1` 明确返回来源复审状态。下一真实回合可授予 typed `SoulTurnSourcePurposeV1::SourceReview`，只有合规 correction 才解除当前限制，旧 revision 仍不可读。OperatorSafe 报告不提供私域正文。
- `UserLocalTimeProvider` 提供用户设备时间与时区。模型可见时间必须带时区；来源返回 `None` 时整项省略，不推测 UTC 或沿用旧值。具体配置见[接入文档](integration.md)。

## 主体投影（0.9.0 引入）

`LLMRuntimeProjectionEnvelope.expression_guidance` 承载仅供模型运行时消费的 `SubjectExpressionDiscipline`。
`runtime_constraints` 现为 `Vec<RuntimeProjectionSourceBlock>`，保留内容来源和保护标记。
显式构造 envelope、Core `InhabitedSubjectProjection` 或 `SubjectSoulRelationshipRuntimeViewV1` 的调用方
必须补齐新字段；后者运行时 view 的序列化形状也改变。0.9.0 当时保留 Store v14；0.11.2 要求 Store v16。
模型使用 `projection.provider_payload().system_memory_block()`；UI/operator/Gateway 展示与诊断使用
`projection.report()` 的对应安全方法，不记录 raw envelope、不重建第二份 renderer。
见 [0.9.0 API 变更与 Store 边界](release-notes-0.9.0.md)。

## Crates

| Crate | 责任 |
| --- | --- |
| `bm-core` | 记忆平面、召回、投影、生命周期、feature 合同和核心错误模型。 |
| `bm-sdk` | `MemoryRuntime` facade、不透明 `MemoryStoreHandle`、request/report 类型、capability catalog、profile snapshot 和私有 persistence kernel。 |
| `bm-store-contract-tests` | 不发布的开发合同测试，覆盖 `bm-sdk` persistence kernel。 |
| `bm-replay` | 开发用 fixture runner、cross-store replay、harness gate 和 benchmark gate；`nonproduction-replay-harness` 不是部署能力。 |
| `bm-evolve` | proposal-only evolution sandbox 合同。 |
| `bm-adapter` | 协议无关 envelope、command、policy、dispatch 和 response 合同。 |
| `bm-entry` | 进程级 runtime opening、profile/auth/source/idempotency 归一化和 adapter response envelope。 |
| `bm-cli` | CLI 命令、capability rendering、platform snapshot 和 memory command execution。 |
| `bm-http`, `bm-wss`, `bm-mcp`, `bm-a2a` | 消费 `bm-entry` 或 `bm-adapter` 的轻量 transport shell，不拥有记忆语义。 |
| `bm-ollama-transparent` | 已发布的 macOS 本地 Ollama App 透明模式 controller，负责跨进程 OS transition lease、精确 PID/start/executable receipt、经验证的 executable 启动与可恢复 `launchd` job authority，以及有界 process/probe report。调用方必须显式提供绝对 gateway path 与 typed memory authority；模型与记忆语义仍由 `bm-llm-gateway` 持有。 |

## 本地共享事实

可信宿主通过 `MemoryStoreHandle` 管理共享。同一 Store 中先调用 `initialize_subject_registry` 登记主体，再挂载各自的 Runtime。使用 `subject_authority_root` 获取当前根，修改注册表时用 `compare_exchange_subject_registry` 提交预期根。注册表实质变更后需重新挂载，旧发布需重新审批。

1. 单条原文只供按 ID 查阅时用 `propose_share(来源运行时, ShareDraft)`。需要普通召回时用 `propose_shared_fact(ShareFactDraft)`，给出 1 至 8 个 `ShareSource`、精确正文（最多 2048 字节）、1 至 8 个接收挂载、理由、到期时间与操作键。来源限同一空间的单条人类文本回合。宿主须确认拟议正文与理由可供所有控制者审阅。
2. 由可信宿主实现 `ShareController`，在展示正文前认证来源绑定的人类并检查禁止披露内容。各控制者分别调用 `decide_share`，每次使用最新回执。所有人 `Approve` 后才可 `Publish`。不要把 Store、审批端口或回执当作可转发的远程凭据。
3. `read_shared_message` 按发布 ID 读取。接收者调用 `MemoryRuntime::recall` 时，从 `MemoryRecallReport.shared_facts` 取得当前本地事实，按文本匹配，每次至多 4 条，受请求 limit 约束。每个接收范围至多 32 个在用版本。该字段只供本地使用，禁止转发至模型或作为新的学习输入。
4. 用 `Restrict` 缩小范围或用 `Revoke` 撤销。来源被遮蔽或删除后不可再读。受保护的审批日志保存拟议事实正文，撤权不保证物理擦除。宿主须提供可信时钟，并自行丢弃已交付的旧副本。

## Runtime 操作

0.11.2 长期记忆控制合同使用 Store v16、long-term material v6 和 control revision v4；历史 v0.10.0 的 Store v15 合同不变。旧 Store 必须显式处置，本轮没有提供隐式迁移或缺字段宽松读取。

长期记忆列表在主体可见性过滤后分页。续页 cursor 绑定查询、主体和快照，失效时需重新查询；它不是授权凭据。禁记规则通过 `list_memory_governance_policies(MemoryLongTermPolicyListRequest)` 和 `get_memory_governance_policy(MemoryLongTermPolicyDetailRequest)` 查询，原事实删除不影响规则管理。规则只约束同一 MemorySpace 中当前 mounted subject 的未来长期事实写入；共同 HumanUser actor 不会把某个 Agent 的规则扩散给其他 Agent，也不会让已有事实隐身。

`mutate_memory_governance_policy(operation_id, request)` 必须提供稳定的 operation ID。selector 省略 space/subject 时绑定当前 Runtime 的空间和 mounted subject，不表示全体主体；显式越界在持久化前拒绝。恢复/解除使用查询所得 `MemoryGovernancePolicyRef { policy_id, policy_revision }` 精确定位；revision 过期时重新查询，禁止按 selector 批量解除。成功结果为 `Committed`，相同 operation/intent 重试为 `Replayed`，不同 intent 复用 operation 被拒绝；旧解除请求不能解除后来新建的同条件规则。列表/详情包含当前规则决策，期限到期后不再阻止匹配写入。

Transcript Mask/DeleteRaw 会在同一事务撤回派生事实的来源证据与关联 facet/graph，current、as-of 和 projection 均遵守当前来源撤回状态；依赖已撤回私聊证据的事实停止展示，独立成立的事实需显式治理才能删除。人工 Correct/Supersede 建立因果屏障，旧 canonical turn 的延迟学习、重试和去重删除不能覆盖它；纠正后新入场来源仍可依法更新，重开不会改变来源入场顺序。

| 操作 | SDK method | 用途 |
| --- | --- | --- |
| Write | `MemoryRuntime::write` | 提交 typed factual candidate、long-term extraction 结果或 governed evidence；公共写入不能创建 procedural owner。 |
| Recall | `MemoryRuntime::recall` | 按 query 取回 memory hits。 |
| Project | `MemoryRuntime::project` | 生成受长度限制的模型上下文 memory block。 |
| Maintain | `MemoryRuntime::maintain` | 在显式配置 LLM client 后执行 post-reply memory maintenance。 |
| Inspect | `MemoryRuntime::inspect` | 返回 recall/operator/lifecycle inspection 数据。 |
| Runtime Skill List / Detail | `MemoryRuntime::list_runtime_skills` / `MemoryRuntime::get_runtime_skill` | 列出和查看运行时沉淀的 procedural memory record，不执行 skill。 |
| Runtime Skill Mutation | `MemoryRuntime::edit_runtime_skill` / `MemoryRuntime::set_runtime_skill_enabled` / `MemoryRuntime::retire_runtime_skill` | 只允许编辑、启停或退役已存在的运行时 Skill；不提供新建、导入或托管标准 Agent Skill。 |
| Long-Term Memory List / Detail | `MemoryRuntime::list_long_term_memory` / `MemoryRuntime::get_long_term_memory` | 列出、搜索、查看已接受的长期记忆，返回脱敏 view、evidence summary、revision/tombstone 信息。 |
| Long-Term Memory Mutation | `MemoryRuntime::mutate_long_term_memory` | 对已接受长期记忆执行 correct、supersede、delete、forget_by_query、mark_stale、change_scope，并返回 affected records、tombstone、projection impact 和 lifecycle report。 |
| Long-Term Governance Policy | `MemoryRuntime::mutate_memory_governance_policy` | 暂停、恢复或 suppress 后续长期记忆更新；影响未来写入治理，不静默删除已接受记忆。 |
| Agent Skill Directory | `MemoryRuntimeBuilder::agent_skill_dirs` / `add_agent_skill_dir` | 宿主把标准 Agent Skill 目录交给 SDK 只读扫描；SDK 只召回和投影摘要，不添加、不编辑、不执行目录资源。 |
| Agent Tool Registry | `MemoryRuntimeBuilder::agent_tool_registry` / `MemoryRuntime::upsert_agent_tool_registry` | 宿主注册工具索引和 fingerprint；SDK 只基于已治理工具经验返回 `agent_tool_hints`，无经验返回空，不做工具路由。 |
| Replay | `MemoryRuntime::replay` | 检查某个 chat 的 turn ledger 历史。 |
| Transcript Attr Write | `MemoryRuntime::record_transcript_attrs` | 给 transcript evidence 追加受治理的 turn/message metadata，用于 replay、export、redaction、repair 和 profile budget。 |
| Memory-Space Export / Import | `MemoryRuntime::export_memory_space` / `MemoryRuntime::import_memory_space` | 在显式 private-material policy 下导出 opaque archive，并原子替换完全相同的 `MemoryArchiveScope`。 |
| Recover / Close | `MemoryRuntime::recover` / `MemoryRuntime::close` | 控制 runtime lifecycle 并产生 lifecycle report。 |

## Universal Long-Term Learning

`MemoryLearningService::builder(...).start()` 会在挂载的 Runtime 提交新任务时唤醒，并按最早的重试或租约截止时间运行。独立 Runtime 或其他进程提交的任务也会在低频复查时被发现，默认间隔为 60 秒，可通过 `MemoryLearningWorkerLimits::reconciliation_interval_ms` 设置。

在 ESP 主循环等自行驱动学习的宿主上，`MemoryLearningEngine::run_due_cycle` 同步返回 `MemoryLearningCycleReport`。`outcome` 给出本轮业务结果，`next_wake` 指示立即继续、经过指定时长再运行或等待变更通知。宿主应在启动时运行一次，等待期间处理通知，并为未收到通知的外部写入保留有界复查。

`finalize_turn` 会提交 canonical turn 及适用的 durable governance intent。之后由 `bm-sdk::MemoryLearningEngine` 统一拥有完整 due-job cycle：exact scope discovery、lease/CAS、当前 transcript/subject/privacy 准入、最小 Provider 外发、候选严格验证、accepted long-term mutation、receipt/audit、retry、blocking、cancellation 与 terminal completion。生产宿主不得再把旧 low-level worker transition 拼成第二套 Worker。

`bm-entry::MemoryLearningService` 是官方异步执行的 process owner。它从已有 `Arc<MemoryRuntime>`、唯一 `GovernanceBindingSource` 和唯一 `GovernanceCredentialResolver` 启动；只有 Store authority、Subject Registry 与 MemorySpace 全部一致的其他 Runtime 才能 attach。已提交授权回合的精确重放同时校验 canonical turn、Store 私有原始输入承诺、历史封存 producer 绑定、主体和 Store 实例。任务已存在时只返回原任务标识，不写 Store、不唤醒 worker，producer 后续撤权也不改变历史回执。缺任务恢复须重新通过当前 producer／来源授权并带精确 Store 前置条件；输入变化和原文撤回均拒绝。

`EntryRuntime` 内部也消费同一 service，因此 server 与 embedded consumer 不存在两套 governance 状态机。

```rust,ignore
let control_authorities = governor_runtime.learning_service_control_authorities()?;
let (service, attachment) = MemoryLearningService::builder(runtime.clone())
    .control_authorities(control_authorities)
    .binding_source(binding_source)
    .credential_resolver(credential_resolver)
    .start()?;

let another_control = another_governor_runtime.learning_service_control_authorities()?;
let another = service.attach_runtime(another_runtime, another_control)?;
service.wake();
service.credential_changed("product.primary-key", 2, "credential-op-2")?;
```

产品 Provider 配置继续由宿主拥有。Beetle 只把不含 secret 的 immutable execution binding snapshot 持久化为 job 历史 authority，绝不保存 raw credential。`provider_config_changed`、`credential_changed` 和 `provider_permission_changed` 是重新读取同一 source、带 operation-aware Store receipt 的 typed notification，不是第二份配置 payload。

Status read 与 recovery control 必须携带 SDK 铸造的 opaque capability。`MemoryRuntime::learning_service_status_authority` 和 `MemoryRuntime::learning_service_control_authorities` 要求 Runtime actor 本身就是 exact active governing `SystemGovernor`；其中每个 recovery authority 绑定 exact Store、registry、MemorySpace、mounted subject、scope 与 recovery kind。`MemoryRuntime::learning_attachment_status_authority` 要求 exact active mounted-subject actor。跨主体、跨 operation 或 foreign Store/registry authority 必须在返回 job identity、reason detail 或执行 mutation 前失败。

## 程序性证据声明权

0.11.2 源码使用 `PostTurnLearningInputV3`；已发布 0.9.0 的 `PostTurnLearningInputV2` 是历史合同，不保留别名或兼容路径。普通回合使用 `PostTurnLearningInputV3::empty()` 或 `with_tool_call_count(n)`，通过 `finalize_turn` 提交；不要求注册 producer，空反馈不创建 procedural job。Selection receipt 证明的是精确投影，不是执行事实声明权。

有反馈时，受信初始化代码使用同 Store、SubjectRegistry、MemorySpace 和 mounted scope 的 active governing `SystemGovernor` runtime：

1. 调用 `control_procedural_producer(MemoryProceduralProducerControlRequest)`，显式提供 operation id、精确 `ProceduralProducerSpecV1`、`Active` 状态与预期前驱 revision。首次注册为 `expected_revision: None`，更新和撤销必须带已有精确 revision。Spec 声明真实 principal、provenance、允许的声明种类、来源分类及精确工具引用，不包含凭证。
2. 用返回的 binding revision 调用 `procedural_submission_capability`，签发不可序列化的 `MemoryProceduralSubmissionCapability`；持久 binding 或 JSON 字段不能自行铸造能力。
3. 只把该受限能力交给指定的进程内 producer，由其调用 `finalize_turn_with_procedural_evidence(&capability, request)`。SDK 在原子准入前重新校验 Store incarnation、registry、scope、当前 producer 权能、来源可见性及 canonical turn/call 绑定。

`EntryRuntime` 提供相同的受信进程初始化控制和签发方法。受信入口可以把能力放入 `AdapterRuntimeServices::procedural_submission`，调用 `EntryRuntime::handle_with_services`；Entry 还会匹配已认证 principal 与 owner。普通 HTTP/MCP/WSS/A2A payload 不能携带该能力。Bearer 认证和 `FinalizeTurn` 操作权限本身不授予证据声明权；没有受信带外配置时，反馈必须被拒绝，不能自动当作可信。宿主不得另存一份 grant 表，也不得每次请求或重开都注册／恢复权限。

执行事实只有 typed outcome 和有界调用引用，没有任意结果正文、错误文本或摘要插槽；显式方法证据另有 canonical 内容及来源引用。`Private`／`Unknown` 方法不能靠 hash、sanitized 标签或 Human 确认变公开。方法被拒绝时，合法准入的执行事实仍可接受；消费治理反馈回执中的 `partially_accepted_count` 和 `method_dispositions`，不能把部分接受显示为全部成功。accepted、partially accepted、deferred、rejected 四种计数划分原始提交组，不代表变动 owner 数。传输重试复用精确 canonical payload，真实额外执行使用独立 call identity。

Producer 收窄／撤权及受治理来源撤回，会立即阻断受影响的 current 与 as-of 读取。既有 `MemoryLearningEngine`／`MemoryLearningService` 在同一持久 job 通道执行有界重算，宿主不得再造 worker 或重算计数。`RuntimeSkillListReport.read_availability` 区分 `Ready`、`Reconciling`、`Blocked`、`SubjectUnavailable`、`ProfileUnavailable` 与 `NotMaterialized`；不可用时可选总数为 `None`，不是伪造的零，也不能继续展示旧方法正文或统计。投影仍受原 backend/profile 支持矩阵约束。

容量不足会持久阻断重算。真实资源问题解决后，必须由 governing runtime 调用 `resume_procedural_reconciliation`，提供 operation id、job id 和精确 expected state revision；wake／reopen 不能自行清除阻断。暂时 Store 争用、预期状态冲突、权限拒绝和闭包损坏，在 `ProceduralLearningSdkError` 中是不同 typed outcome；不能解析私密错误文本决定恢复。永久 producer 撤权或 owner 删除不能被重试、archive restore 或重算逆转；已退役 Runtime Skill 即使重算保留的使用贡献，也仍然退役。

合法预算准入自然过期或被新报告替换时，必须通过原 Runtime 重新准入和规划。Core 返回 `RuntimeBudgetReadmissionRequired`；procedural 公共面返回 `StoreUnavailable/StoreCommitRejected`，由官方 worker 使用已有的有界重试策略处理，不能当作持久数据损坏。payload 篡改、跨 Store authority 和容量拒绝不是重新准入信号；不得复用被拒 admission 或绕过 CAS。

完整重开后，通过 `procedural_reconciliation_status(MemoryProceduralReconciliationStatusRequest { authority: runtime.learning_attachment_status_authority()? })` 发现容量阻断。报告包含 `read_availability`、typed `block_reason` 和可选 `recovery`（`job_id`、`expected_state_revision`）。Capability 绑定实际 mounted Runtime，调用者不能指定其他主体或任意 job key；结果来自同一个不可变 Store 快照，不返回 raw job、来源证据或记忆正文。`MemoryLearningAttachment::status` 的 `procedural_reconciliation` 字段实时消费同一报告，worker 的 Idle 不会掩盖持久阻断。真实容量问题解决后，才把精确 recovery target 交给另行获权的 governing Runtime 恢复；旧引用由 CAS 拒绝，恢复引用本身不是写入授权。

只有 `RuntimeObservation` 和 `HumanUser` 来源可以声明执行事实或 usage feedback。`GovernedSource` 与 `ModelInferred` 可以提供经准入的方法声明，不能证明执行成功或不匹配；新声明也不能继承已撤权或撤回来源的执行贡献。Owner 引用数／revision 容量超限返回 typed capacity error，不代表 Store 损坏。

## Subject Soul Provisioning

`bm-sdk` 0.11.2 提供宿主无关的 Subject Soul 建档与生命周期公共合同。宿主只能提交 typed intent；Soul revision、generation、material、manifest、ledger、审计、事件和 durable operation receipt 由 Core、SDK 与 Store 在同一事务中拥有。Adapter、HTTP、MCP、Console 或宿主数据库不得维护第二套 Soul 状态，也不得先写默认人格再覆盖。

| 操作 | SDK surface | 合同 |
| --- | --- | --- |
| 可选首次建档 | `MemoryRuntime::provision_subject_soul` + `SubjectSoulProvisionIntentV1` | `Unseeded` 是零 mutation 的合法状态；`Founding` 只接受同一 MemorySpace 中 active `HumanUser` 的 canonical partial charter，并原子创建 generation 1 / revision 1。 |
| 安全读取 | `MemoryRuntime::read_subject_soul` + `SubjectSoulReadRequestV1` | 公共读取只允许 `OperatorSafe` metadata；`Current` 与 `Exact` selector 由 immutable closure 验证，terminated generation 只返回 tombstone metadata。 |
| 安全导出 | `MemoryRuntime::export_subject_soul_operator_safe` | 仅返回 state、generation、revision、digest、origin 和安全 tombstone；不返回 founding charter、SelfAuthoredCore、Private Garden、Inner Life、private docs 或关系私密正文。 |
| 受治理披露 | `MemoryRuntime::disclose_subject_soul_governed` | 只消费 Store-verified Soul/relationship closure，并按 MentalPrivacy 与 Relationship Source 的有效 disclosure ceiling 返回受治理摘要、改写或拒绝；宿主不能传入自称安全的摘要。 |
| 生命周期 | `MemoryRuntime::archive_subject_soul_self_governed` / `restore_subject_soul_self_governed` / `mutate_subject_soul` | self-governed archive/restore 的 capability 由 SDK 内部注入，不向 caller 暴露；maintenance archive/restore 使用 typed `SystemGovernor`；reset/reseed/delete 必须同时绑定 `SystemGovernor` 与同空间 active `HumanUser` confirmation、exact generation/head/manifest。 |
| 关系来源 | `MemoryRuntime::control_relationship_source` / `read_relationship_source` | 公共 contribution 只接受 exact relationship member `HumanUser`；Agent self-boundary 与 SystemGovernor floor 由 SDK 内部 capability owner 执行。Relationship Source Constitution 的 source root 与 manifest root 使用独立双 root / 四 CAS，Soul lifecycle 不能代替关系治理。 |
| 受治理投影 | `MemoryRuntime::project_with_options`（`MemoryProjectionOptions::new().subject_soul_selector(...)`） | current projection 读取 verified current Soul，historical projection 必须显式提供 exact Soul selector，不能把当前 Soul 错套到历史 memory projection。 |

Founding charter 是可选、可部分提供的主体宪章，不是 raw 人物画像。它只承载 identity anchor、character tendencies、priority/non-negotiable constitution、默认回应/主动性/关系姿态，以及边界、求真、自保、修复和变更原则。Display name、用户称呼、外貌背景、任务角色、工具习惯和宿主 presentation 仍由宿主相应 owner 管理，不能借建档晋升为 Soul。

建档成功后，任何人格变化都必须进入既有 self-authored revision proposal/governance；宿主不能每轮重复 provision。reset/reseed/delete 是独立破坏性生命周期：旧 generation 的 raw material 与派生私域数据必须在同一事务中清除，旧 exact selector 只能得到安全 tombstone。SPV1 不定义 raw Soul import、Portable Vault、加密 wire 或密钥生命周期；这些继续由 EAP2 拥有。

所有失败都通过 `SubjectSoulSdkError { operation, key, disposition }` 返回 typed 结果。调用方应对 `ExpectedStateConflict` 重读 verified state 后重试；`RepairRequired`、`AuthorityRejected`、`CapacityRejected` 或 `StoreCommitRejected` 不得降级为直接写 Store。

Generation-owned Soul layer envelope、自治 capability、Core revision plan 和 Store post-image 都不是公共宿主写入面。SDK 自己从持久 governance job、verified Soul snapshot 与 typed evidence 运行自治裁决，并在一个 operation-aware Store batch 内提交；宿主不能提交 `origin`、`revision`、`next_core`、ledger 或 raw private-layer JSON 来声称“自主演化”。

## Memory Evidence System

Conversation Transcript Substrate 发布面是当前已落地的基础证据合同，用于 governed transcript commit、redacted replay、lifecycle review 和 archive-ready evidence handling。它不是宿主任务系统，也不替代 Soul Governance、Subject Projection、Program Memory、procedural memory 或已接受的长期记忆平面。

owner 仍然是 `MemoryRuntime`：宿主和 adapter 提供 canonical turn delta、actor attribution 和 opaque host refs；Beetle Memory 负责提交 evidence、执行治理并返回 report。外部代码不能另写一套 transcript store，也不能从 raw conversation history 自行推断 memory facts。

`MemoryScope::new(channel, chat_id)` 仍是单 agent 默认接入形态。若宿主有区别于 legacy chat id 的稳定 conversation id，可使用 `MemoryScope::with_conversation_id(...)`；`finalize_turn` 和 `commit_transcript` 也会记住最近一次提交的 transcript conversation，供后续 recall、projection、maintenance 和 inspection 使用。

SDK transcript 操作：

| 操作 | SDK surface | 用途 |
| --- | --- | --- |
| Transcript Commit | `MemoryRuntime::finalize_turn` + `CanonicalTurnDelta`；手动提交使用 `MemoryTranscriptCommitRequest` / `MemoryTranscriptCommitReport`，通过 `MemoryRuntime::commit_transcript` 调用 | 将 canonical turn 及其中已结算的助手消息作为 governed evidence 提交到 `memory_space_id + channel_id + conversation_id`。 |
| Redacted Transcript Replay | `MemoryTranscriptReplayRequest` / `MemoryTranscriptReplayReport`，通过 `MemoryRuntime::replay_transcript` 调用 | 通过 model context、host UI、operator audit 或 export 等分层视图读取 transcript evidence。 |
| Conversation Catalog | `MemoryConversationListRequest` / `MemoryConversationListReport`，通过 `MemoryRuntime::list_conversations` 调用 | 列出当前 mounted subject 可见且已有受治理 evidence 的 conversations，可按 channel 与 lifecycle 过滤。 |
| Transcript Timeline | `MemoryTranscriptTimelineRequest` / `MemoryTranscriptTimelineReport`，通过 `MemoryRuntime::query_transcript_timeline` 调用 | 围绕 `Latest`、`Before`、`After`、durable anchor、sequence、UTC time 或 UTC range 内第一条可见消息读取同一 conversation。 |
| Transcript Search | `MemoryTranscriptSearchRequest` / `MemoryTranscriptSearchReport`，通过 `MemoryRuntime::search_transcripts` 调用 | 在 exact conversation 或当前 mounted subject 范围搜索可见 transcript text，返回受治理 excerpt 与可进入 timeline 的 anchor。 |
| Transcript Activity | `MemoryTranscriptActivityRequest` / `MemoryTranscriptActivityReport`，通过 `MemoryRuntime::query_transcript_activity` 调用 | 计算有界 UTC 半开区间内的可见消息数及首末 anchor，供日期导航使用。 |
| Transcript Lifecycle | `MemoryTranscriptLifecycleRequest` / `MemoryTranscriptLifecycleReport`，通过 `MemoryRuntime::request_transcript_lifecycle` 调用 | 执行 archive、mask、delete raw content 或 lifecycle review，并产出 audit。 |
| Transcript Repair | `MemoryTranscriptRepairRequest` / `MemoryTranscriptRepairReport`，通过 `MemoryRuntime::repair_transcript` 调用 | 检查 Memory-owned evidence link 断裂，不扫描宿主业务数据库。 |
| Transcript Attr Write | `MemoryTranscriptAttrWriteRequest` / `MemoryTranscriptAttrWriteReport`，通过 `MemoryRuntime::record_transcript_attrs` 调用 | 在 transcript target 已存在后写入 turn/message `TranscriptAttrEnvelope`。适用于每条消息的模型用量、运行延迟/状态、附件摘要、provenance 标签等轻量 metadata。 |
| Transcript Export | `MemoryTranscriptExportRequest` / `MemoryTranscriptExportReport`，通过 `MemoryRuntime::export_transcript` 调用；`MemorySpaceExportRequest { private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate, .. }` 会把 private transcript material 及其依赖的 export-visible index 作为一个受治理 closure 排除 | 导出 redacted transcript slice；除非调用方明确选择 `IncludePrivate`，否则 private transcript material 不进入公开 memory-space archive。 |

`bm-sdk` 0.12.0 使用按顺序排列的 `CanonicalTurnDelta.assistant_messages: Vec<TranscriptAssistantMessage>`。每项包含 `message`，其结算状态为 `Complete` 或 `InterruptedDeliveredPrefix`。`Delivered` 回合至少有一条助手消息，且全部为 `Complete`。`Cancelled`、`UpstreamFailed` 或 `IncompleteStream` 回合可保留已结算的 `Complete` 消息，末尾最多再有一条 `InterruptedDeliveredPrefix`；未结算的流式片段不属于 transcript 输入。`UserOnly` 和 `RejectedByPolicy` 没有助手消息。若一回合助手消息超过 16 条，或任一助手消息正文超过 4 KiB，intake 拒绝整回合，不截断。同一 turn id 重试必须使用原 canonical payload，包含消息顺序与结算状态；修改 payload 会冲突。

`MemoryTranscriptReplayRequest` 和 `MemoryTranscriptExportRequest` 接收 `limit` 与可选 `cursor`；对应 report 返回 `next_cursor` 和 `has_more`。SDK 调用方应通过 `MemoryRuntime` 分页 replay/export transcript，不应下沉到 core/store trait。Runtime profile budget 可以裁剪 page size、每 turn 可见 host refs、每 turn/message 可见 attrs、redaction items、lifecycle derived refs 和 repair issues 数量，但不能放宽 redaction、lifecycle 或 privacy policy。Lifecycle 和 repair report 的列表被裁剪时会设置 `profile_budget_applied=true`。

CTQ1 query surface 统一使用 Store-owned `TranscriptQueryCursor`。调用方必须把它当 opaque value：不得解码、铸造、签名、持久化 claims 或注入 host cursor authority。Cursor validation 绑定 operation、exact MemorySpace、mounted subject、filters、view、query digest、方向/anchor、Store incarnation 与 owner/index generation；每一页都重新执行 capability、subject、lifecycle、privacy 和 disclosure。Catalog/timeline 继续受 `transcript_replay` 控制；indexed search/activity 还分别要求 `transcript_search` 和 `transcript_activity`。Platform capability snapshot 通过 `beetle-memory.platform.capability.v8` 暴露这些开关。

`HostUi` 只是 **host-presentable redacted disclosure view**。它不是聊天窗口 API、分页方向、宿主产品名、transcript index owner 或 authorization token。Catalog、timeline、search、activity 只返回 Runtime hydration 后仍能通过请求 view 脱敏规则的结果。Search hit 携带受治理的 Unicode-safe excerpt 和 durable `TranscriptAnchor`；宿主应把 anchor 交给 `TranscriptTimelineAnchor::Around`，不得在 UI 内扫描或二次匹配 transcript 正文。

当前 macOS SDK 使用 Store schema 代次 19，不读取 v0.14.0 的代次 18。此前发布的 tag 各有精确 Store 代次。不提供 public Store migration API、compatibility reader、双写或 automatic migration；旧代、partial 与 foreign schema payload 都会 fail closed。旧代数据由其 owner 决定处理方式；archive export/import 不是 schema migration。

Timeline 支持 latest、before、after、around-anchor、around-sequence、around-time 与 first-visible-in-range；页内 turn 始终按 sequence 正序，report 可返回 opaque older/newer cursor。日历换算归宿主：按用户 IANA timezone 把本地日期转换为 canonical UTC `[start_inclusive, end_exclusive)` 后再调用 Memory。不得假设每天都是 86400 秒，DST 当天可以是 23 或 25 小时；Transcript 查询消费显式 UTC 区间，不持久保存日历时区；模型上下文的本地时间 provider 是独立展示输入。

已发布的 v0.11.2 保留 CTQ1 public query shape 与 capability snapshot v5。其 Store v16 增加事实来源入场／屏障及原子撤源闭包，并保留方法／任务 provenance 与 Soul 来源复审保证，不新增第二套 Transcript 查询模型。Store v17 的本地自动化合同不能充当真实数据、Provider、GUI/UAT、crates.io 或托管 Release 证据。

Transcript attrs 是 Memory-owned transcript metadata，不是宿主业务对象库。每条 attr 都必须有 `TranscriptAttrTarget`、命名空间化 key、`TranscriptAttrValueKind`、JSON value、`HostRefVisibility`、`TranscriptAttrSource`、`TranscriptAttrGovernance` 和可选 `TranscriptAttrLink`。`HostUi` replay 只返回 HostUi-visible attrs，`ModelContext` 只返回 model-context attrs，`OperatorAudit` 返回审计可见 attrs，`Export` 只返回 export-visible 且 `export_allowed=true` 的 attrs；`RawOwnerOnly` 仍是内部视图。Repair report 会把 target turn/message 缺失、attr source key 不匹配、非法 key、超限 value、corrupt attr record 作为 fail-closed issue。`DeleteRaw` 默认隐藏 attrs；`OperatorAuditOnlyAfterMask` 最多保留脱敏后的审计 metadata，raw deletion 后绝不返回原始 attr value。

`MemoryTranscriptAttrWriteReport` 除 lifecycle report 外，还会返回 `accepted_attrs`、`rejected_attrs`、`redactions_preview`、`profile_budget_applied` 和 `audit_event_id`。Transport adapter 必须返回这些 SDK 字段，不能把 report 压成计数。

不要把宿主 owner record 或 raw payload 塞进 attrs。`Task`、`TaskDelegation`、`PolicyDecision`、`HumanGate`、`CapabilityCall`、`ArtifactRecord`、`FileWorkspace`、file revision、Memory governance command/report 本体都必须留在各自 owner record；attrs 最多链接它们或提供轻量展示标签。Attr value 不能包含 raw prompt、provider secret、raw memory value、本地真实文件路径、完整附件内容或宿主私有数据库 payload。

`HostUi` transcript replay 是宿主 UI 读回聊天记录的安全视图，由 `capabilities.transcript_replay` 控制，不依赖 `MemoryRuntime::replay` 使用的 debug/inspection `capabilities.replay`。

核心发布面概念：

| 概念 | 合同 |
| --- | --- |
| `ConversationKey` | 由 `memory_space_id`、`channel_id` 和 `conversation_id` 组成；`chat_id` 继续作为 `MemoryReplayRequest` 的 turn-ledger inspection key。 |
| `ActorAttribution` | 保留 speaker、subject、actor subject、mounted subject、agent id 和 trigger source，不把它们压成一个身份。 |
| `HostOpaqueRef` | 携带 task、project、ticket、document、order 等宿主对象引用，但 Memory 不解析宿主业务状态机；`HostRefVisibility` 会按 replay/export view 执行，`label` 会在非 owner 允许视图外做字段级脱敏，并在 redaction report 中记录 `HostRefLabel`。 |
| `TranscriptAttrEnvelope` | 承载受治理的 turn/message metadata。`TranscriptAttrScope` 是 `turn` 或 `message`；key 必须在 `host.*` 或 `memory.*` 命名空间下；value 由 `TranscriptAttrValueKind` 声明类型；visibility、export policy、redaction policy、source、links 和 value-size budget 由 Memory 执行。 |
| `RedactedTranscriptSlice` | 分离 raw owner-only、model-context、host-UI、operator-audit 和 export 视图，并返回结构化 `TranscriptRedactionReportItem` 以及 message/host ref 脱敏计数。 |
| `TranscriptLifecycleRequest` | 必须产出 report 和 audit event；删除 raw transcript content 不会静默删除已接受的长期记忆。`TranscriptLifecycleReport` 会返回 affected turn ids、message ids、按视图脱敏后的 host refs、host-ref redaction items，以及已知的 Memory-owned derived refs。lifecycle request completed 不等于 transcript changed；没有命中 turn 时 `affected_turns=0`，SDK lifecycle report 必须是 `changed=false`。 |
| `TranscriptEvidenceRef` / `DerivedMemoryRef` | Memory 自己的结构化 evidence reference，用于把 transcript evidence 连接到已接受的长期记忆、共享事实、程序性记忆、私域材料或 soul handoff。展示 citation 可以继续是字符串，但治理逻辑不应只靠字符串解析。 |
| `TranscriptTurnPage` / `TranscriptRepairReport` | 提供有界 transcript 分页和 repair 诊断，用于发现 source turn 缺失、`MissingSourceMessage`、orphan derived ref、corrupt transcript record、mismatched source key、duplicate sequence/cursor evidence；repair report 必须 fail closed，不能掩盖断裂的 Memory-owned evidence link。 |
| `TranscriptGovernanceBudget` | 由 runtime budget/profile owner 提供的 transcript page size、可见 host refs、turn/message attrs、redaction report items、lifecycle derived refs、repair issues 数量上限。Store backend 只负责持久化和分页，不拥有 profile budget policy。 |

隐私和投影边界：

- Transcript evidence 不会自动变成 canonical fact、soul mutation、procedural skill 或 task experience。
- accepted long-term、shared factual、private garden、soul candidate handoff 与受治理 post-turn procedural write 会写入结构化 transcript-derived refs，供 lifecycle impact review 使用。
- Runtime recall、projection、maintenance、long-term refresh 和 operator inspection 会优先消费 transcript-backed evidence，再退到 legacy `SessionStore(chat_id)` shadow；如果 transcript 已 mask、delete raw，或 legacy `chat_id` alias 不可信，这些路径会 fail closed，不会回退读取 session shadow 原文。
- Assistant self-claim 在被对应记忆平面治理前，只是 low-authority transcript evidence。
- `HostUi` replay 不得泄漏 private garden、inner-life、soul-private raw material、backend trace 或 operator-only audit 内容。
- `ModelContext` replay 必须经过 privacy gate、profile budget 和模型可见 projection policy。
- Host refs 默认保持 opaque；replay 可以展示 metadata 和 relation，不返回宿主对象 payload。`Export` 只返回 export-visible refs，`ModelContext` 只返回 model-context refs。
- `MemoryRuntime::finalize_turn` 同时报告 session 和 transcript commit 状态。Transcript owner identity、turn id 与 canonical digest 判定重试和冲突；Session shadow 中正文相同不代表该 turn 已提交，也不能用来回填新 turn。

`CanonicalTurnDelta.input_messages` 只包含本轮输入。对于 full-history 协议请求，先解码消息并调用 `bm_sdk::protocol_window_user_delta(&messages)`：它选择最后一个 assistant entry 之后的非空 user 消息，空 assistant/tool-call 同样是边界；没有 assistant 边界时，全部 user 都属于当前未回答组。只有工具续接、没有新 user 时，不产生新 user 输入。不要比较历史正文去重：不同 turn id 的相同发言仍是独立证据。同一 turn 重试应复用原 id 与原 canonical payload，修改 payload 会冲突。旧 Core Session-only `commit_canonical_turn_delta` 和正文重叠 `canonical_user_delta` 已删除；SDK 宿主使用 `finalize_turn` 或 `commit_transcript`。

### 统一会话与多步回合原语

面向互动宿主与工具调用循环（单条用户指令触发多步助手输出、工具调用、工具结果或中途插话），`MemoryRuntime` 提供增量回合原语，以及接收 `MemoryMutationOperationIdentity` 的持久化幂等回执变体 `*_durable`：

| 操作 | SDK 方法 | HTTP 路由 | WSS 指令 | CLI 子命令 |
| --- | --- | --- | --- | --- |
| 创建空白会话 | `create_conversation` / `create_conversation_durable` | `POST /memory/conversations/create` | `command.create_conversation` | `create-conversation` |
| 更新会话元数据 | `update_conversation_meta` / `update_conversation_meta_durable` | `POST /memory/conversations/update` | `command.update_conversation_meta` | `update-conversation-meta` |
| 开启开放回合 | `begin_turn` / `begin_turn_durable` | `POST /memory/transcript/turns/begin` | `command.begin_turn` | `begin-turn` |
| 追加有序条目 | `append_turn_items` / `append_turn_items_durable` | `POST /memory/transcript/turns/append` | `command.append_turn_items` | `append-turn-items` |
| 结算关闭回合 | `finish_turn` / `finish_turn_durable` | `POST /memory/transcript/turns/finish` | `command.finish_turn` | `finish-turn` |
| 记录工作里程碑 | `record_work_milestone` / `record_work_milestone_durable` | `POST /memory/transcript/turns/milestone` | `command.record_work_milestone` | `record-work-milestone` |
| 回合内分页读取 | `read_turn_items_page` | `POST /memory/transcript/turns/items` | `command.read_turn_items_page` | `read-turn-items-page` |
| 按需分片读取 Blob | `read_transcript_blob` | `POST /memory/transcript/blobs/read` | `command.read_transcript_blob` | `read-transcript-blob` |
| 查询回合运行观测 | `query_turn_execution_observations` | *(仅限 SDK 内核接口)* | *(仅限 SDK 内核接口)* | *(仅限 SDK 内核接口)* |

核心使用约定：

- `begin_turn` 在模型调用前立即开启 `TurnPhase::Open` 回合并落盘初始用户消息。指定 `stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt` 可在进程异常重启后自动收口残留开放回合。
- `append_turn_items` 通过幂等 `append_op_id` 顺序追加 `UserMessage`、`AssistantMessage`、`ToolCall`、`ToolResult`、`SystemEvent` 与 `WorkMilestone`。超出内联阈值的长正文和工具输出会自动分流到独占 `BlobBacked` 存储而不拒收；读取时通过 `read_transcript_blob` 携带 `offset` / `max_bytes` 分片读取（HTTP/WSS 传输层自动按 `http_body_max_bytes` 封顶分片并返回 `has_more`）。模型原始思维链（`thinking`、`reasoning_content`、`<think>`）仅在 `AssistantMessage` 准入边界剥离，不触碰用户输入，不入库。
- `finish_turn` 将回合结算为终态 `TurnTerminalStatus`，自动补齐未闭合工具调用的中断结果，原子同步目录、索引与工作连续性，且仅当回合正常结算为 `Completed` 并保持 `RawAvailable` 时唤醒后台学习服务。
- 多视图与安全边界：通过鉴权的 SDK、HTTP、WSS 与 CLI 调用方可以显式请求 `HostUi`、`ModelContext` 或 `OperatorAudit`（`OperatorAudit` 另需 `Inspect` 或 `ConsoleRead` 权限；`Export` / `RawOwnerOnly` 禁止经普通查询通道透传）。面向模型的 `bm-mcp` 与 `bm-a2a` 仅允许 `ModelContext` 视图，且 `bm-mcp` 不暴露任何回合写入原语（包括 `finalize_turn`、`create_conversation`、`update_conversation_meta`、`begin_turn`、`append_turn_items`、`finish_turn`、`record_work_milestone`）。

## Request Shapes

最常用的 SDK request types：

| Request type | 必填字段 | 说明 |
| --- | --- | --- |
| `MemoryWriteRequest::Candidates` | `candidates` | 提交 typed factual candidate。公共 write surface 会拒绝 procedural target；Runtime Skill 与 Agent Tool 经验只能由受治理的 post-turn learning 创建。 |
| `MemoryWriteRequest::LongTermExtraction` | `extraction` | 用于 extraction pipeline 已经产出 validated long-term memory extraction 的场景。 |
| `MemoryWriteRequest::GovernedEvidenceDocuments` | `mutations` | 在同一事务中创建、修订或删除 governed evidence owner、source claim 和派生索引。`Upsert` 携带有界 `GovernedEvidenceDocumentDraft`；`Delete` 必须携带 expected owner revision。 |
| `MemoryRecallRequest` | `temporal_operation`, `query`, `limit`, `structured_query_facets`, `tool_registry_refs` | 返回运行时 Skill hits、标准 Agent Skill hits、working recall inspection 和经验型 `agent_tool_hints`；structured facets 是 typed query constraint，无治理经验时 `agent_tool_hints=[]`。 |
| `MemoryProjectionRequest` | `binding`, `temporal_operation`, `user_query`, `system_max_len`, `recent_messages_limit`, `pressure`, `mode_input`, `structured_query_facets`, `tool_registry_refs` | `Preview` 只读投影；`Turn { turn_id }` 把 current execution projection 及其签名 selection receipt 绑定到之后交给 `finalize_turn` 的 exact turn。 |
| `MemoryTurnFinalizeRequest` | `turn`, `learning`, `pressure`, `mode_input` | 原子提交 canonical turn 与 durable post-turn intent。`learning: PostTurnLearningInputV3` 携带 optional signed selection receipt 和 typed feedback；声明权是独立的非 wire capability，caller 不能直接写 procedural owner。 |
| `MemoryEvidenceDocumentReadRequest` | `memory_space_id`, `document_ids` | 通过 `MemoryRuntime::read_governed_evidence_documents(request)` 精确、有界地读取 governed evidence documents。runtime 会拒绝 memory-space 不一致、空/重复 document id 和超过当前 profile read budget 的请求；结果经过 privacy filter，并携带 typed owner identity、revision、canonical evidence binding、安全 source metadata 与有界 body/chunks。 |
| `MemoryInspectionRequest` | `query`, `system_max_len`, `pressure`, `mode_input` | 返回 capability、lifecycle、operator inspection 数据、Agent Skill 目录扫描报告和 Agent Tool registry 报告。 |
| `RuntimeSkillListRequest` | `owning_scope`, `query`, `include_disabled`, `include_retired`, `limit` | 只列出显式 Subject 或 SharedProgram scope manifest 中的 exact typed owners。 |
| `RuntimeSkillDetailRequest` | `locator` | locator 同时绑定 owning scope、owner ref 和 expected revision；名称不能翻译成 identity。 |
| `RuntimeSkillEditRequest` | `locator`, `title`, `topic`, `summary`, `procedure`, `edit_reason`, `observed_at` | 以 locator revision 为并发前提，成功后追加 immutable owner revision，并返回 `current_locator`。 |
| `RuntimeSkillSetEnabledRequest` | `locator`, `enabled`, `observed_at` | 追加 lifecycle revision，不写 `skill_meta`。 |
| `RuntimeSkillRetireRequest` | `locator`, `observed_at` | 追加 disabled + retired revision并保留 lineage；不物理删除 owner。 |
| `MemoryLongTermListRequest` | `query`, `limit`, `view` | 通过 `MemoryRuntime::list_long_term_memory` 读取 accepted long-term memory 列表；支持 `cursor` 分页，默认面向 `HostUi` 脱敏 embedded record 的 source metadata。 |
| `MemoryLongTermDetailRequest` | `target`, `view` | 通过 record id、slot 或 transcript derived ref 查看一条长期记忆及 revision/tombstone/evidence refs。 |
| `MemoryLongTermMutationRequest` | `operation`, `reason`, `dry_run`, `mode_input` | 执行 correct、supersede、delete、forget_by_query、mark_stale 或 change_scope；批量 forget 必须先 dry-run preview 并带 confirmation token。 |
| `MemoryLongTermPolicyRequest` | `operation`, `reason`, `dry_run`, `mode_input` | 执行 pause、resume、suppress 或 remove_suppression；被 policy 拦截的后续写入会进入 SDK governance report。 |
| `MemoryConversationListRequest` | `channel_id`, `lifecycle`, `limit`, `cursor`, `view` | 列出 runtime mounted subject 可见的 evidenceful conversations；`TranscriptCatalogLifecycle` 控制仅 active 或 active + archived。 |
| `MemoryTranscriptTimelineRequest` | `channel_id`, `conversation_id`, `anchor`, `limit`, `cursor`, `view` | 使用 `TranscriptTimelineAnchor` 查询 exact conversation；search/activity 返回的 anchor 可直接回到该 timeline。 |
| `MemoryTranscriptSearchRequest` | `scope`, `query_text`, `sort`, `lifecycle`, `limit`, `cursor`, `view` | 在 mounted subject 或 exact conversation 内执行 governed text search；空、仅标点、非法或超预算查询在 Store search 前拒绝。 |
| `MemoryTranscriptActivityRequest` | `channel_id`, `conversation_id`, `ranges`, `lifecycle`, `view` | 计算 sorted、non-overlapping UTC 半开区间并返回 visible count 与首末 `TranscriptAnchor`。 |
| `MemoryTranscriptAttrWriteRequest` | `memory_space_id`, `channel_id`, `conversation_id`, `attrs`, `dry_run` | 把受治理的 `TranscriptAttrEnvelope` metadata 写到已存在的 transcript turn/message。`idempotency_key` 用于宿主/adapter 关联；dry-run 只校验 target 存在和 attr envelope 规则，不落库，并返回 rejected attrs 与 `redactions_preview`。 |
| `MemoryReplayRequest` | `chat_id`, `limit` | 只做 inspection 的 replay surface。 |
| `MemorySpaceExportRequest` | `scope`, `private_material_policy` | 使用 `MemoryArchiveScope::subject(...)` 或 `MemoryArchiveScope::shared_program(...)`，返回带 canonical governed root 的 opaque archive。 |
| `MemorySpaceImportRequest` | `scope`, `expected_private_material_policy`, `archive` | 在 store mutation 前重算 archive root；仅当 runtime、request 与 archive 的精确 scope 和 private-material policy 全部一致时原子替换。 |
| `MemoryRecoverRequest` | `trigger`, `mode_input` | 执行可恢复 lifecycle recovery。 |
| `MemoryCloseRequest` | `reason` | 发出 close lifecycle report。 |

`Preview` 不会铸造 selection receipt，也不能作为执行身份。真实执行必须由宿主在请求入口
选择一个稳定 turn id，使用 `Turn { turn_id }` 投影，完整保留返回的 receipt，并在同一个
canonical turn 的 `finalize_turn` 中原样提交。同一 turn 的重试复用 id 与 receipt；即使正文
相同，后续 turn 也必须使用新 id。宿主不得从 selected ids、digest 或日志重建 receipt。

通用 adapter dispatch 支持 write、recall、project、inspect、recover、replay、long-term list/detail/mutate/policy、transcript attr write、capabilities、close。受治理的 memory-space export/import 绑定 runtime，不再通过旧的自由 snapshot 命令暴露。Maintain 只在调用方通过 `AdapterRuntimeServices` 显式提供 LLM/HTTP services 时执行；未注入 services 的 dispatch 会返回结构化拒绝。

`governed_adapter_json_command_schema` 只是顶层 transport discovery schema，不是嵌套 Core
request 的第二份 schema。`turn`、`learning`、`mode_input`、registry refs 等字段在这里保持
shallow object；严格 typed serde decoder 才是权威，会拒绝缺失或未知的嵌套字段。消费者必须
使用 SDK 导出的 request type，不能把 discovery schema 当成完整 payload generator。

Transport helper crates 会对其声明的 memory operations 使用共享 JSON adapter decoder；subscribe 这类 stream-only operation 仍属于 transport-specific 行为。每种协议的 route/frame/tool/message 表面见 [部署文档](deployment.md)。

## Accepted Long-Term Memory Control

Beetle Memory 已接受的长期记忆真源在 `MemoryRuntime`。宿主可以把用户自然语言命令映射成 SDK request，但不能在自己的 SQLite、本地 JSON 或 UI state 中维护一套“看起来已删除/已修改”的 shadow memory。

来源撤回会从 current/as-of 候选及模型交付中移除失效证据。Operator detail 的不可变 control revision 历史仍可保留来源身份审计元数据；撤回不等于擦除审计历史，也不等于删除已接受的事实正文。

控制面和自动写入面是两条不同路径：

- `MemoryWriteRequest::Candidates` / `LongTermExtraction` 负责把候选内容交给 Memory 治理、合并和写入。
- `MemoryLongTermMutationRequest` 负责用户或 operator 对已接受长期记忆做 correction、supersede、delete、forget、scope change。
- `MemoryLongTermPolicyRequest` 负责“以后不要记这类事情”或“暂停这个范围的长期记忆更新”。
- Transcript lifecycle 的 `DeleteRaw` / `Mask` 只处理 conversation evidence；它会报告 `DerivedMemoryRef` impact，但不会自动删除 accepted long-term memory。失效来源证据及 facet/graph 会同事务撤回；要删除 accepted fact 正文，仍须调用长期记忆控制面。
- Runtime Skill 管理面只管理 procedural memory 中的 runtime skill，不等同普通长期记忆的 edit/retire。

所有 mutation report 都必须可用于审计：affected records、tombstones、transcript refs、projection impact、deferred governance impact、policy decision 和 lifecycle report 由 SDK 返回。Profile 不允许某项操作时，SDK 返回结构化拒绝；宿主不得 fallback 到本地 DB 直接改 store。

长期记忆控制能力由 `MemoryCapabilityCatalog` 暴露：

```rust
let capabilities = runtime.capabilities();
assert!(capabilities.long_term_control_inspect.visible);
assert!(capabilities.long_term_control_mutation.visible);
assert!(capabilities.long_term_control_policy.visible);
```

`long_term_control_bulk_forget` 是高风险能力。低配或 embedded profile 可以只开放 targeted inspect/mutation/policy，并隐藏 destructive bulk forget。

## Agent Tool API

Agent Tool 是宿主真实可执行工具。Beetle Memory 不管理、不安装、不执行工具，也不保存完整工具 schema。宿主只把 compact registry snapshot 和 fingerprint 注册给 Memory，用于把历史工具经验绑定到当前工具合同。

SDK / HTTP 的共同语义：

- 有已治理经验时，recall/project 返回 `agent_tool_hints`，其中包含 `tool_id`、`registry_id`、`schema_fingerprint`、经验原因、权限/风险标签和 `host_execution_required=true`。
- 没有已治理经验时，返回 `agent_tool_hints=[]` 和 `tool_experience_status.reason="no_governed_tool_experience"`；宿主自行决定冷启动时暴露哪些工具。
- 宿主按 hint 里的 `tool_id` / `registry_ref` 取自己的完整 schema，再拼接到真正的 LLM tools 参数。
- Memory 返回的 hint 不是授权；权限、用户确认、执行、错误处理和 provider payload 都由宿主负责。

独立 HTTP 部署支持以下 registry 路由：

| Route | Method | 用途 |
| --- | --- | --- |
| `/agent-tool-registries/{id}` | `PUT` | 注册或更新 compact registry snapshot，payload 的 `registry_id` 必须和 path 一致。 |
| `/agent-tool-registries` | `GET` | 返回当前 registry snapshots 和 registry 报告。 |
| `/agent-tool-registries/{id}` | `GET` | 返回单个 registry snapshot。 |
| `/agent-tool-registries/{id}` | `DELETE` | 删除 registry snapshot；不会删除已沉淀的历史经验，但后续 projection 会因 registry 缺失或 fingerprint mismatch 拒绝旧经验。 |

真实 turn 的 `/memory/project` 使用 `binding: {"kind":"turn","turn_id":"..."}`。
宿主执行工具后，提交同一个 canonical turn id 和投影返回的签名 `selection_receipt`。
通过 `/memory/finalize-turn` 提交反馈还要求受信入口提供匹配的非 wire producer capability；
通用路由不会自行授予。`/memory/write` 不接受工具反馈或 procedural owner 创建。
Typed 执行事实没有自由文本 summary/result 插槽；方法证据单独接受来源与隐私准入。

## Console API

Console API 只服务独立部署形态的配置台，不属于 SDK 集成方必须暴露的接口。SDK 宿主仍只消费 `bm-sdk` 或 memory adapter surface；宿主自己的配置页、账户页和 UI 由宿主负责。

`bm-entry` 持有 console 状态，`bm-http` 只负责把 `/console/*` 请求路由到 entry console 操作。Console API 不写 memory plane，不实现第二套记忆语义，也不替代 `/memory/*`。

`/console/overview` 的指标来自同一进程内的真实 runtime 状态：系统信息读取当前运行系统、CPU、内存和系统时间；存储占用前半段读取当前 Beetle Memory store 路径实际占用，后半段读取当前系统总存储；写入、召回、投影指标由 `/memory/*` 操作结果回写。配置台前端不得硬编码这些观测值，只能在后端不可达时使用本地占位数据。

| Route | Method | 用途 |
| --- | --- | --- |
| `/console/overview` | `GET` | 返回系统信息、运行形态、观测指标、内核摘要、session 概览和当前记忆上下文。 |
| `/console/skills` | `GET` | 返回运行时 Skill 列表和统计。 |
| `/console/skills/detail` | `POST` | 按 typed owner locator 返回单条运行时 Skill 详情。 |
| `/console/skills` | `PATCH` | 按 typed owner locator 创建不可变的新修订。 |
| `/console/skills/enabled` | `PATCH` | 按 typed owner locator 启用或停用运行时 Skill。 |
| `/console/skills/retire` | `POST` | 按 typed owner locator 将运行时 Skill 追加为 retired 修订。 |
| `/console/llm-gateway` | `GET` | 返回 LLM Gateway 操作面：OpenAI/Ollama/MCP 端点、规则导出命令和 smoke checks。 |
| `/console/llm-gateway/smoke-checks/{id}/run` | `POST` | 运行后端白名单中的 LLM Gateway HTTP 探针，并返回 `status`、`httpStatus`、`durationMs` 和受限 `reason`。 |
| `/console/transports` | `GET` | 列出通信草稿。 |
| `/console/transports/{id}` | `PATCH` | 修改草稿的开关或地址。 |
| `/console/devices` | `GET` | 列出设备草稿及密钥指纹。 |
| `/console/devices` | `POST` | 创建设备草稿并返回一次性 `appKeyOnce`。 |
| `/console/devices/{id}` | `PATCH` | 修改草稿的目标权限或名称。 |
| `/console/devices/{id}/rotate-key` | `POST` | 更换草稿密钥并返回一次性 `appKeyOnce`。 |
| `/console/session` | `GET` | 返回已配对 session 的账户和主体摘要。 |

安全边界：

- 列表接口永远不返回 app_key 明文，只返回 `appKeyFingerprint`。
- 新增和轮换设备时，`appKeyOnce` 只在该次响应中返回。
- 通信和设备的 `status: "draft"` 表示修改仅在当前运行时保留。通信开关与地址不会改变监听，设备的 `desiredStatus` 和草稿密钥不会改变鉴权或使现有凭据失效。请通过宿主启动配置设置监听和访问凭据。
- Skill 管理页只管理运行时 procedural memory，不新增、不导入标准 Agent Skill，不提供 marketplace、executor 或 workflow runner。
- 标准 Agent Skill 通过 SDK builder 或独立部署的 `BM_AGENT_SKILL_DIRS` 配置只读挂载；运行时只扫描 `SKILL.md` 摘要、资源计数和指纹，召回时不读取或执行 scripts/assets。
- LLM Gateway 验收运行接口只接受后端已知的 smoke check `id`，不执行前端传入的任意命令。

## Capability Catalog

每个 runtime 都暴露 `MemoryCapabilityCatalog`。能力可见性由所选 profile、compiled features、runtime policy 和 privacy policy 共同决定。

```rust
let capabilities = runtime.capabilities();
assert!(capabilities.write.visible);
assert!(capabilities.recall.visible);
assert!(capabilities.transcript_replay.visible);
```

通过 CLI 输出稳定 platform snapshot：

```bash
cargo run --locked -p bm-cli --bin bm --no-default-features \
  --features profile-server-linux-memory-gateway -- \
  platform capability-snapshot \
  --profile profile-server-linux-memory-gateway
```

## 边界

外部代码可以选择 profile、打开受支持的 store backend、调用 SDK 操作并消费 report。外部代码不能绕过 `MemoryRuntime` 写记忆状态，也不能实现一条语义不同的 adapter/store 并行路径。
