# Beetle Memory 0.15.2 Source Release Notes

This source release completes governance protocol bindings, lifecycle/archive capabilities, and verified byte persistence for in-process embedded SDK hosts. Its published identity is the verified `v0.15.2` Git tag. The Store schema remains identical to 0.15.0 / 0.15.1 (rejecting v0.14.0 and earlier stores without automatic migration).

## Key Changes

- **Anthropic Governance Binding Protocol**: Added `AnthropicMessages` to `PostTurnGovernanceProviderProtocolV1` (and `EntryGovernanceModelProtocol`) with a distinct canonical commitment digest tag, plus `PostTurnGovernanceFailureCode::AnthropicContentMissing` for native `/v1/messages` governance bindings.
- **In-Process Embedded SDK Recovery, Scoped Archives & Transcript Search**: Enabled `recover`, `export_memory_space`, `import_memory_space`, and `export_subject_soul` across `*-embedded-sdk` profiles for in-process hosts, and enabled SQLite-indexed `search_transcript` and `transcript_activity` on `profile-linux-device-embedded-sdk`.
- **Verified `MemorySpaceArchive` Byte Codec**: Added `MemorySpaceArchive::to_verified_bytes(&self) -> Result<Vec<u8>>` and `MemorySpaceArchive::from_verified_bytes(bytes: &[u8]) -> Result<Self>`, enabling durable archive persistence across restarts while keeping `StoreSnapshot` private and fail-closed verifying `GovernedScopeArchiveRootV2` (`closure_sha256`, scope/policy boundaries, and current Store schema generation) on decode.
