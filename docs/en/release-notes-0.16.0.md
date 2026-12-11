# Beetle Memory 0.16.0 Source Release Notes

This source release upgrades persistence to **Store v26** (clean break; older Store generations are rejected without automatic migration) and adds cross-session working continuity, atomic batch turn finalization, brief projection, cooperative learning yield, and injectable embedded flash storage I/O across `bm-sdk`. Its published identity is the verified `v0.16.0` Git tag.

## Highlights

- **Injectable `EmbeddedStorageIo` and append-only `wal.log` (Store v26)**: `StoreBackendConfig::with_embedded_storage_io` accepts host-provided flash/VFS storage implementations (`pub trait EmbeddedStorageIo`, without forced `Send + Sync` trait bounds on the trait itself), while the built-in `DefaultVfsStorageIo` uses single-frame CRC32 append-only `wal.log` commits and idle snapshot compaction.
- **Cross-session working continuity (`SubjectWorkingContinuityV1`)**: `finalize_turn` and `finalize_turn_batch` deterministically maintain a bounded relationship-gated continuity buffer per mounted subject with atomic withdrawal on `Transcript` `Mask` / `DeleteRaw` and `SubjectSoul` lifecycle resets.
- **Non-breaking batch commit and brief projection**: Adds `MemoryRuntime::finalize_turn_batch(MemoryTurnBatchFinalizeRequest)` and `MemoryRuntime::project_brief(MemoryBriefProjectionRequest)` alongside the unchanged `project` and `finalize_turn` contracts.
- **Cooperative learning yield & subject-wide discovery**: Adds `GovernanceExecutionPortFailure::Yielded`, `MemoryLearningCycleOutcome::Yielded`, and `MemoryLearningEngine::attach_subject_wide` so foreground-busy hosts can defer background consolidation without consuming retry budgets, plus single-pulse consolidation on `profile-esp-embedded-sdk`.
