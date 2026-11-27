# Beetle Memory 0.15.1 Source Release Notes

This source release completes embedded and cross-platform SDK integration contracts. Its published identity is the verified `v0.15.1` Git tag. The Store schema remains identical to 0.15.0 (rejecting v0.14.0 and earlier stores without automatic migration).

## Key Changes

- **SQLite & Cross-Target Alignment**: Upgraded workspace `rusqlite` to `0.43` (`libsqlite3-sys 0.40`) and added cross-target compile gates for ESP32 RISC-V (`riscv32imafc-esp-espidf`, `riscv32imc-esp-espidf`) and Linux `musl` (`aarch64-unknown-linux-musl`, `armv7-unknown-linux-musleabihf`, `x86_64-unknown-linux-musl`).
- **ESP Flash Persistence & RAM Optimization**: Added `StoreBackendConfig::embedded_persistent(root, profile)` for constrained MCU Flash VFS mounts such as ESP-IDF LittleFS (within the 31-byte relative path budget, without `canonicalize` or file locks), featuring crash-safe journal recovery, on-demand blob reads (no RAM residency), streaming `ev.jl` appends, and automatic budget tightening on PSRAM-less chips via firmware resource probes.
- **ESP Lightweight Maintenance, Turn Receipts & Skill Mounts**: Enabled host-driven lightweight maintenance (`maintain_lightweight`), signed `ProceduralProjectionBindingV1::Turn` projection receipts (admitting post-turn SubjectSoul / PrivateGarden learning through `finalize_turn` and `MemoryLearningEngine`), and `canonicalize`-free read-only `AgentSkillDirConfig` mounts on ESP profiles.
- **Embedded Linux Board SDK Profile**: Added `profile-linux-device-embedded-sdk` (`ProfileId::LinuxDeviceEmbeddedSdk`), defaulting to `UnavailableUserLocalTimeProvider` for host-injected `UserLocalTimeProvider` and scoping `iana-time-zone` / `jiff` strictly to desktop profiles.
