#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{BTreeMap, BTreeSet};

use std::fs::{self, File, OpenOptions};

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};

use std::path::{Path, PathBuf};

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::memory::{MEMORY_MUTATION_AUDIT_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE};

use bm_core::{Error, Result};

use serde::{Deserialize, Serialize};

use serde_json::Value;

use sha2::{Digest, Sha256};

use crate::enforce_event_key_budget;

use crate::store_internal::snapshot::StoreSnapshotBlob;

#[cfg(feature = "nonproduction-replay-harness")]
use crate::store_internal::transaction::{
    read_consistent_from_state, validate_restore_post_image_blob_bytes,
};

use crate::{
    enforce_logical_key_budget, store_budget_error,
    store_internal::platform::StoreOpenPreflight,
    store_internal::schema::{
        admit_store_json_address, admit_store_json_document, classify_store_blob_address,
        StoreAddressAdmission,
    },
    store_internal::transaction::{
        apply_transaction, read_bounded_known_keys_from_parts, read_scoped_projection_from_parts,
        scoped_projection_dependency_addresses, scoped_projection_root_addresses,
        validate_immutable_read_session_capacity, validate_scoped_projection_post_image,
        BackendTransactionState, StoreAdmissionAuthority, StoreBackendUsage,
        StoreBoundedKnownBlobRead, StoreBoundedKnownJsonRead, StoreBoundedKnownKeyReadResult,
        StoreImmutableReadSession, StoreReadReceipt, StoreReadSessionState,
        StoreTransactionAdmission, StoreTransactionContext,
    },
    MemoryStoreEvent, StoreBackendConfig, StoreCapacityBudget, StoreEngine, StoreEngineMutation,
    StoreEventLog, StoreMetricEventSourceRead, StorePathBudget, StoreRepairPolicy,
    StoreRepairReport, StoreSchemaManifest, StoreSnapshot, StoreSnapshotJsonDoc,
    StoreTransactionReport, StoreTransactionRequest, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::{StoreConsistentReadRequest, StoreConsistentReadResult, StoreSnapshotReplaceReport};

const FILE_ADDRESSING_VERSION: u64 = 2;

const FILE_ADDRESSING_DATA_DIR: &str = "_v2";

const FILE_ADDRESSING_INDEX_DIR: &str = "_keys";

const MIN_PHYSICAL_DIGEST_HEX_CHARS: usize = 16;

const MAX_PHYSICAL_DIGEST_HEX_CHARS: usize = 32;

const TRANSACTION_LOCK_FILE: &str = ".beetle-memory.lock";

const TRANSACTION_MARKER_FILE: &str = ".beetle-memory.transaction";

const TRANSACTION_REPAIR_REQUIRED_STAGE: &str = "memory_write_transaction_repair_required";

#[cfg(feature = "nonproduction-replay-harness")]
static SNAPSHOT_IMPORT_SEQUENCE: Mutex<u64> = Mutex::new(1);

static DURABILITY_TRACE_SEQUENCE: Mutex<u64> = Mutex::new(1);

static CANONICAL_ROOT_GATES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();

pub struct FileStoreEngine {
    root: PathBuf,
    local_root_gate: Arc<Mutex<()>>,
    fsync: bool,
    capacity: StoreCapacityBudget,
    path_budget: StorePathBudget,
    lock_timeout: std::time::Duration,
    admission_authority: StoreAdmissionAuthority,
}

struct FileBackendLock<'a> {
    _advisory_lock: File,
    _local_root_gate: MutexGuard<'a, ()>,
}

struct FileImmutableReadSession<'a> {
    engine: &'a FileStoreEngine,
    _lock: FileBackendLock<'a>,
    read: StoreReadSessionState,
}

struct ScopedJsonRead {
    documents: BTreeMap<(String, String), Value>,
    logical_bytes: usize,
}

impl StoreImmutableReadSession for FileImmutableReadSession<'_> {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        let mut reads = Vec::with_capacity(addresses.len());
        for (namespace, key) in addresses {
            let value = match self.engine.get_json_value_unlocked_bounded(
                namespace,
                key,
                self.read.remaining_json_bytes(),
            ) {
                Ok(value) => value.map(|(value, _)| value),
                Err(error) => return self.read.fail(error),
            };
            reads.push(self.read.record_json(namespace, key, value)?);
        }
        Ok(reads)
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        let mut reads = Vec::with_capacity(addresses.len());
        for (namespace, key) in addresses {
            let value = match self.engine.get_blob_unlocked_bounded(
                namespace,
                key,
                self.read.remaining_blob_bytes(),
            ) {
                Ok(value) => value.map(|(value, _)| value),
                Err(error) => return self.read.fail(error),
            };
            reads.push(self.read.record_blob(namespace, key, value)?);
        }
        Ok(reads)
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        self.read.receipt()
    }

    fn begin_catalog_scan(&mut self) -> Result<()> {
        self.read.begin_catalog_scan()
    }

    fn checkpoint_catalog_batch(&mut self) -> Result<StoreReadReceipt> {
        self.read.checkpoint_catalog_batch()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
enum FileTransactionJournalState {
    Prepared,
    Committed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTransactionImage {
    json: Vec<FileTransactionJsonValue>,
    blobs: Vec<FileTransactionBlobValue>,
    events: FileTransactionEventsImage,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FileTransactionEventsImage {
    Append {
        prefix_len: u64,
        events: Vec<MemoryStoreEvent>,
    },
    Replace {
        events: Vec<MemoryStoreEvent>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTransactionJsonValue {
    namespace: String,
    key: String,
    value: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTransactionBlobValue {
    namespace: String,
    key: String,
    value: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTransactionJournal {
    schema_version: u64,
    transaction_id: String,
    state: FileTransactionJournalState,
    before: FileTransactionImage,
    after: FileTransactionImage,
    checksum: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileKeyIndex {
    addressing_version: u64,
    key: String,
}

impl FileTransactionJournal {
    fn new(
        transaction_id: String,
        before: FileTransactionImage,
        after: FileTransactionImage,
    ) -> Result<Self> {
        let mut journal = Self {
            schema_version: 2,
            transaction_id,
            state: FileTransactionJournalState::Prepared,
            before,
            after,
            checksum: String::new(),
        };
        journal.refresh_checksum()?;
        Ok(journal)
    }

    fn refresh_checksum(&mut self) -> Result<()> {
        self.checksum = self.expected_checksum()?;
        Ok(())
    }

    fn verify_checksum(&self) -> Result<()> {
        if self.checksum != self.expected_checksum()? {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                "file transaction journal checksum mismatch",
            ));
        }
        Ok(())
    }

    fn validate_image_address_contract(&self) -> Result<()> {
        fn json_addresses(image: &FileTransactionImage) -> Result<BTreeSet<(&str, &str)>> {
            let addresses = image
                .json
                .iter()
                .map(|entry| (entry.namespace.as_str(), entry.key.as_str()))
                .collect_btree_set();
            if addresses.len() != image.json.len() {
                return Err(Error::config(
                    TRANSACTION_REPAIR_REQUIRED_STAGE,
                    "file transaction journal contains duplicate JSON addresses",
                ));
            }
            Ok(addresses)
        }
        fn blob_addresses(image: &FileTransactionImage) -> Result<BTreeSet<(&str, &str)>> {
            let addresses = image
                .blobs
                .iter()
                .map(|entry| (entry.namespace.as_str(), entry.key.as_str()))
                .collect_btree_set();
            if addresses.len() != image.blobs.len() {
                return Err(Error::config(
                    TRANSACTION_REPAIR_REQUIRED_STAGE,
                    "file transaction journal contains duplicate blob addresses",
                ));
            }
            Ok(addresses)
        }

        if self.transaction_id.trim().is_empty()
            || json_addresses(&self.before)? != json_addresses(&self.after)?
            || blob_addresses(&self.before)? != blob_addresses(&self.after)?
        {
            return Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                "file transaction journal before/after address closure mismatch",
            ));
        }
        match (&self.before.events, &self.after.events) {
            (
                FileTransactionEventsImage::Append {
                    prefix_len: before, ..
                },
                FileTransactionEventsImage::Append {
                    prefix_len: after, ..
                },
            ) if before == after => Ok(()),
            (
                FileTransactionEventsImage::Replace { .. },
                FileTransactionEventsImage::Replace { .. },
            ) => Ok(()),
            _ => Err(Error::config(
                TRANSACTION_REPAIR_REQUIRED_STAGE,
                "file transaction journal event image contract mismatch",
            )),
        }
    }

    fn expected_checksum(&self) -> Result<String> {
        let bytes = bm_core::compact_runtime::json::to_vec(&(
            self.schema_version,
            &self.transaction_id,
            self.state,
            &self.before,
            &self.after,
        ))
        .map_err(|error| Error::config("file_store_transaction", error.to_string()))?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
}

#[derive(Clone, Debug)]
struct PhysicalKeyPaths {
    data_path: PathBuf,
    index_path: PathBuf,
    legacy_path: PathBuf,
}

#[cfg(test)]
mod tests;

mod engine_ops;
mod fs_helpers;
#[allow(unused_imports)]
use self::fs_helpers::canonical_root_gate;
#[allow(unused_imports)]
use self::fs_helpers::collect_tmp_files;
#[allow(unused_imports)]
use self::fs_helpers::contains_persistent_file;
#[allow(unused_imports)]
use self::fs_helpers::entry_name_utf8;
#[allow(unused_imports)]
use self::fs_helpers::events_jsonl_bytes;
#[allow(unused_imports)]
use self::fs_helpers::has_complete_journal_shape;
#[allow(unused_imports)]
use self::fs_helpers::is_orphan_tmp_path;
#[allow(unused_imports)]
use self::fs_helpers::list_child_directory_names;
#[allow(unused_imports)]
use self::fs_helpers::optional_metric_source_file_len;
#[allow(unused_imports)]
use self::fs_helpers::push_bounded_event_line;
#[allow(unused_imports)]
use self::fs_helpers::read_directory_entries_strict_bounded;
#[allow(unused_imports)]
use self::fs_helpers::read_events_from_reader_bounded;
#[allow(unused_imports)]
use self::fs_helpers::read_events_jsonl_bounded;
#[allow(unused_imports)]
use self::fs_helpers::read_events_jsonl_bounded_with_receipt;
#[allow(unused_imports)]
use self::fs_helpers::read_events_jsonl_prefix_bounded;
#[allow(unused_imports)]
use self::fs_helpers::read_file_bounded;
#[allow(unused_imports)]
pub(crate) use self::fs_helpers::read_metric_events_from_root;
#[allow(unused_imports)]
use self::fs_helpers::required_metric_source_file_len;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::fs_helpers::transaction_contains_operation_pair;
#[cfg(not(feature = "nonproduction-replay-harness"))]
#[allow(unused_imports)]
use self::fs_helpers::transaction_contains_operation_pair;
mod snapshot_io_helpers;
#[allow(unused_imports)]
use self::snapshot_io_helpers::atomic_write;
#[allow(unused_imports)]
use self::snapshot_io_helpers::complete_rename_durability;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::count_deleted_blob_keys;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::count_deleted_json_keys;
#[allow(unused_imports)]
use self::snapshot_io_helpers::current_unix_secs;
#[allow(unused_imports)]
use self::snapshot_io_helpers::digest_parts;
#[allow(unused_imports)]
use self::snapshot_io_helpers::durability_trace;
#[allow(unused_imports)]
use self::snapshot_io_helpers::hex_decode_to_string;
#[allow(unused_imports)]
use self::snapshot_io_helpers::hex_encode;
#[allow(unused_imports)]
use self::snapshot_io_helpers::is_not_found_or_invalid_filename;
#[allow(unused_imports)]
use self::snapshot_io_helpers::list_child_directory_names_bounded;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::move_path_if_exists;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::namespace_set;
#[allow(unused_imports)]
use self::snapshot_io_helpers::physical_key_digest;
#[allow(unused_imports)]
use self::snapshot_io_helpers::remove_file_if_exists;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::remove_path_if_exists;
#[cfg(feature = "nonproduction-replay-harness")]
#[allow(unused_imports)]
use self::snapshot_io_helpers::snapshot_import_id;
#[allow(unused_imports)]
use self::snapshot_io_helpers::sync_directory;

mod scoped_projection_ops;
