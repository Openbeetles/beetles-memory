# Beetle Memory 0.15.1 源码发布说明

本次源码发布补齐嵌入式与跨平台 SDK 接入合同，正式身份以完成回读的 `v0.15.1` Git tag 为准。Store schema 与 0.15.0 保持一致（拒绝读取 v0.14.0 及更早代次数据，无自动迁移）。

## 主要变更

- **依赖与跨架构目标对齐**：Workspace `rusqlite` 升级至 `0.43`（`libsqlite3-sys 0.40`）；新增 ESP32 RISC-V（`riscv32imafc-esp-espidf`、`riscv32imc-esp-espidf`）与嵌入式 Linux `musl`（`aarch64-unknown-linux-musl`、`armv7-unknown-linux-musleabihf`、`x86_64-unknown-linux-musl`）交叉编译门禁。
- **ESP Flash 持久化与内存优化**：新增 `StoreBackendConfig::embedded_persistent(root, profile)`，面向 ESP-IDF LittleFS 等受限 Flash VFS（遵守 31 字节相对路径预算，不依赖 `canonicalize` 或文件锁），支持断电恢复校验、blob 按需读盘（不常驻 RAM）、`ev.jl` 流式追加，并在无 PSRAM 芯片上按真实固件探针自动收紧运行时预算。
- **ESP 轻量后置维护、Turn 回执与技能挂载**：`ProfileId::EspEmbeddedSdk` 开放宿主驱动的轻量后置维护（`maintain_lightweight`）、`ProceduralProjectionBindingV1::Turn` 签名投影回执（打通 `finalize_turn` 与 `MemoryLearningEngine` 的 SubjectSoul / PrivateGarden 后置学习来源准入），以及兼容无 `canonicalize` VFS 的只读 `AgentSkillDirConfig` 技能摘要挂载。
- **嵌入式 Linux 板端 SDK Profile**：新增 `profile-linux-device-embedded-sdk`（`ProfileId::LinuxDeviceEmbeddedSdk`），默认不读取板端系统时区（由宿主通过 `UserLocalTimeProvider` 注入），并将 `iana-time-zone` / `jiff` 收窄为仅桌面 Profile 编译。
