# Store Backends

The private `bm-sdk` persistence kernel owns memory persistence. Integrators select a backend and capacity posture through `MemoryStoreHandle`; they do not define memory tables, event lineage, snapshot envelopes, or repair semantics.

## Backends

| Backend | Constructor | Suitable for | Constraints |
| --- | --- | --- | --- |
| In-memory | `StoreBackendConfig::in_memory(profile)` | Tests, examples, short-lived hosts, compact ESP smoke paths | Volatile process-local state |
| SQLite | `StoreBackendConfig::sqlite(path, profile)` | Linux device, desktop, and server hosts that need durable indexed storage | Requires sqlite-capable profile/store features; rejected by ESP profiles |
| Embedded (Flash persistent) | `StoreBackendConfig::embedded_persistent(root, profile)` | Durable MCU Flash VFS deployments (such as ESP-IDF LittleFS) | Fits within 31-byte relative path limits without `canonicalize`/`flock`; streams event appends and reads blobs on demand |

## Opening A Store

```rust
use bm_sdk::{MemoryStoreHandle, ProfileId, StoreBackendConfig};

let profile = ProfileId::ServerLinuxMemoryGateway;
let store = MemoryStoreHandle::open(StoreBackendConfig::sqlite(
    "/var/lib/beetle-memory/memory.sqlite3",
    profile,
)?)?;
let open_report = store.open_report();
```

Keep the `StoreOpenReport` in startup diagnostics. It carries schema and repair findings that operators need before the runtime starts accepting writes.

The desktop app and its transparent Ollama gateway share one SQLite database at the configured path. Opening an existing directory, a foreign database, or an incompatible Beetle Memory schema returns an error and preserves the original. To start fresh, choose a separate, unused database path.

## Mount status

`open_report().mount_mode` reports the state observed during open. At the storage floor, an existing SQLite database can open in `ReadOnlyCapacity` mode so authorized history remains readable. The Store returns `open_event_id` only when it recorded an open event. After freeing space, call `runtime.refresh_runtime_resource_snapshot()?` on the same runtime and retry the write. Check `open_report().repair` for the findings from this open.

## Current Source Schema Admission: Store v35

The current source accepts **Store v35** only (`STORE_SCHEMA_VERSION = 35`), extending the Store v21 foundation documented in the [0.16.0 source release notes](release-notes-0.16.0.md) with full cross-incarnation subject isolation, unified physical single-source transcripts, atomic Open Turn `DeleteRaw`, SQLite `verify_sqlite` / `repair_sqlite` / offline `compact_sqlite` maintenance entry points, retired subject and incarnation erasure, governed memory graph pagination, version manifest v9 incremental closure, append-only `wal.log` and injectable `EmbeddedStorageIo` flash support, and clean-break schema isolation. Older Store generations (including Store v34 and earlier) fail closed on open without writes or automatic migration.

## Historical 0.12.0 Schema Admission: Store v17

The 0.12.0 source accepts only Store v17. Ordered assistant messages, per-message settlement, exact turn identity, Session shadow, transcript attrs/auxiliary material, host-reference labels, and indexes are validated as one governed closure. `DeleteRaw` clears affected raw content and dependent session summary text in that closure. Store v16 fails closed on open: no compatibility read, automatic migration, dual write, or silent replacement. A complete old Store remains with its matching old source tag; any data transition requires a separate owner decision. Archive import does not migrate schema. See the [0.12.0 source release notes](release-notes-0.12.0.md).

## Historical 0.11.2 Schema Admission: Store v16

The 0.11.2 source accepts only Store v16, with immutable long-term material v6 and control revision v4. Canonical turns persist factual admission order; long-term owners retain the control barrier and transition basis. Governance policies bind exact identity/revision to atomic operation receipts. Transcript source withdrawal updates factual evidence and governed indexes in the same transaction. Adapter V2 remains the envelope version, but policy requests and responses have changed; all Beetle crates must come from the same source tag.

Store v15 and earlier are rejected without writing, automatic migration, or creating an empty replacement. Real data is not migrated or deleted by this release. Use a new synthetic Store for development; rollback requires the old source tag and its matching complete Store. Archive import is not a schema migration.

## Historical 0.10.0 Schema Admission: Store v15

The 0.10.0 source accepts only Store v15. Required method provenance, task contributions and persona source review use post-turn input/evidence V3, method material V4, application ledger V3, semantic job/scope index/receipt V4, projection receipt V2, Soul schema 2, source-dependents schema 2 and reconciliation checkpoint schema 2. Long-term material v5 and Adapter V2 are unchanged by this stage.

Opening Store v14 or older is rejected without writing, migrating or silently creating an empty replacement. Validation uses synthetic Stores; real data has not been deleted or migrated. InMemory, File and SQLite share atomic owner/material/head/source/receipt/audit validation and budgeted dependency reads. Missing sources or partial state require repair; recomputing digests does not create authority.

## Historical 0.9.0 Schema Admission

The 0.9.0 source accepts Store v14, the same format as 0.8.0; upgrading from 0.8.0 does not itself require migration or rebuilding data. Store v13 from 0.7.0 and earlier formats remain rejected by the existing clean break, with no migration, compatibility reader or automatic replacement Store. Rejection does not rewrite the original bytes.

Store v14 binds durable producer revisions, current subject validity, exact governed-source dependencies, execution/method contributions and bounded reconciliation checkpoints to the existing atomic mutation/receipt/audit closure. Procedural evidence/job/index/ledger/receipt use V2; Agent Tool material/head use V3, while Runtime Skill owner records use schema 2. Unchanged long-term material remains v5. Reopen checks the same closure, including checkpoint publication receipts and retained contribution references; missing or contradictory authority requires repair rather than trusting a resealed digest. Capacity blocks remain durable until explicit authorized recovery. These changes do not expand backend/profile projection support.

## Published 0.7.0 Schema Admission

The 0.7.0 source accepts Store v13 and immutable long-term material v5 only. Store v13 preserves semantic Post-Turn Governance Job V3 and immutable binding closure, and adds subject-owned Agent Tool experience material/manifests, procedural evidence/jobs/receipts/application ledgers, protected signing authority and governed Runtime Skill dependencies. File, SQLite and in-memory admission validate typed post-images in each transaction; reopen and snapshot import verify complete owner/dependency closure. Canonical Session/Transcript intake is atomic and retains an exact turn digest.

There is no migration API, compatibility reader, dual write, or automatic migration. Store v12 and earlier generations, partial v13 state, orphaned owners/dependencies and foreign schemas fail closed. Older disposable development data must be explicitly recreated by its owner; this release does not delete real data. Public archive export/import is neither a schema migration nor a way to carry signing authority or revive protected Runtime Skill owners.

## Capacity and key limits

The profile limits the size of logical keys, individual records, transactions and archive operations. SQLite also measures the filesystem that holds the database. The reserve is the greater of 8 MiB and 1% of the volume size rounded up to a whole byte. Read the measured free space, reserve and remaining growth allowance from `runtime.runtime_budget().filesystem_headroom`.

For a committed SQLite write, `transaction.budget_report.sqlite` reports main database growth, peak rollback journal size and peak combined growth rounded to filesystem allocation units. If a transaction would cross the reserve, the SDK returns `store_medium_capacity` and rolls it back. After freeing space, refresh the runtime's resource snapshot and retry.

## Ownership Rules

Allowed:

- Choose the backend and data path. Embedded flash also accepts an fsync policy.
- Read `StoreOpenReport`, `StoreRepairReport`, lifecycle reports, and operator diagnosis.
- Use `MemoryRuntime::export_memory_space` / `import_memory_space` with an exact `MemoryArchiveScope` for atomic archive replacement.

Not allowed:

- Write memory state by bypassing `MemoryRuntime`.
- Define a separate memory schema or snapshot envelope.
- Add a second store implementation inside adapter crates.
- Enable sqlite for ESP profiles.
