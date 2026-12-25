#![cfg_attr(feature = "target-esp", allow(dead_code))]
use bm_core::compact_runtime::digest::DeterministicSha256;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{MemoryStoreEvent, StoreSchemaManifest, STORE_SCHEMA_ID};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StoreSnapshot {
    pub schema_id: String,
    pub schema_manifest: StoreSchemaManifest,
    pub json_docs: Vec<StoreSnapshotJsonDoc>,
    pub blobs: Vec<StoreSnapshotBlob>,
    pub events: Vec<MemoryStoreEvent>,
}

impl StoreSnapshot {
    pub fn new(
        schema_manifest: StoreSchemaManifest,
        json_docs: Vec<StoreSnapshotJsonDoc>,
        blobs: Vec<StoreSnapshotBlob>,
        events: Vec<MemoryStoreEvent>,
    ) -> Self {
        Self {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_manifest,
            json_docs,
            blobs,
            events,
        }
    }

    pub fn export_report(&self) -> StoreSnapshotExportReport {
        StoreSnapshotExportReport {
            schema_id: self.schema_id.clone(),
            json_docs: self.json_docs.len(),
            blobs: self.blobs.len(),
            events: self.events.len(),
            state_fingerprint: self.state_fingerprint(),
            event_fingerprint: self.event_fingerprint(),
        }
    }

    pub fn state_fingerprint(&self) -> String {
        let mut json_docs = self.json_docs.clone();
        json_docs.compact_sort_by(|left, right| {
            left.namespace
                .cmp(&right.namespace)
                .then_with(|| left.key.cmp(&right.key))
        });
        let mut blobs = self.blobs.clone();
        blobs.compact_sort_by(|left, right| {
            left.namespace
                .cmp(&right.namespace)
                .then_with(|| left.key.cmp(&right.key))
        });
        let mut hasher = DeterministicSha256::with_domain("store_snapshot_state_v1");
        hasher.write_usize(json_docs.len());
        for doc in json_docs {
            hasher.write_str(&doc.namespace);
            hasher.write_str(&doc.key);
            hasher.write_str(
                &bm_core::compact_runtime::json::to_string(&doc.value).unwrap_or_default(),
            );
        }
        hasher.write_usize(blobs.len());
        for blob in blobs {
            hasher.write_str(&blob.namespace);
            hasher.write_str(&blob.key);
            hasher.write_bytes(&blob.value);
        }
        hasher.finish_hex32()
    }

    pub fn event_fingerprint(&self) -> String {
        let mut hasher = DeterministicSha256::with_domain("store_snapshot_event_v1");
        hasher.write_usize(self.events.len());
        for event in &self.events {
            hasher.write_str(&event.event_id);
            hasher.write_str(&event.kind_name);
            hasher.write_str(&event.scope.agent_id);
            hasher.write_str(&event.scope.owner_id);
            hasher.write_str(&event.scope.memory_space_id);
            hasher.write_str(&event.scope.subject_id);
            hasher.write_opt_str(event.scope.conversation_id.as_deref());
            hasher.write_str(&event.scope.channel);
            hasher.write_str(&event.scope.chat_id);
            hasher.write_str(&event.plane);
            hasher.write_str(&event.record_key);
            hasher.write_str(&event.content_hash);
            hasher.write_u32(event.schema_version);
            hasher.write_u64(event.timestamp_unix_secs);
        }
        hasher.finish_hex32()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StoreSnapshotJsonDoc {
    pub namespace: String,
    pub key: String,
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreSnapshotBlob {
    pub namespace: String,
    pub key: String,
    pub value: Vec<u8>,
}

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
#[derive(Debug, PartialEq)]
pub(crate) enum ArchiveDataRow {
    Json(StoreSnapshotJsonDoc),
    Blob(StoreSnapshotBlob),
}

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
#[derive(Clone, Copy)]
pub(crate) enum ArchiveDocumentPolicy {
    Private {
        visual: bool,
        retained_revisions_per_owner: usize,
    },
    Public {
        retained_revisions_per_owner: usize,
    },
}

#[cfg(all(feature = "sqlite-store", not(feature = "target-esp")))]
impl ArchiveDocumentPolicy {
    pub(crate) fn new(
        policy: crate::MemorySpacePrivateMaterialPolicy,
        visual: bool,
        retained_revisions_per_owner: usize,
    ) -> bm_core::Result<Self> {
        match (policy, visual) {
            (crate::MemorySpacePrivateMaterialPolicy::IncludePrivate, visual) => {
                Ok(Self::Private {
                    visual,
                    retained_revisions_per_owner,
                })
            }
            (crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate, false) => Ok(Self::Public {
                retained_revisions_per_owner,
            }),
            _ => Err(bm_core::Error::config_code(
                "memory_space_archive_stream",
                "visual_media_requires_private_scope",
            )),
        }
    }
    pub(crate) fn retained_revisions_per_owner(self) -> usize {
        match self {
            Self::Private {
                retained_revisions_per_owner,
                ..
            }
            | Self::Public {
                retained_revisions_per_owner,
            } => retained_revisions_per_owner,
        }
    }
    pub(crate) fn visual(self) -> bool {
        matches!(self, Self::Private { visual: true, .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreSnapshotExportReport {
    pub schema_id: String,
    pub json_docs: usize,
    pub blobs: usize,
    pub events: usize,
    pub state_fingerprint: String,
    pub event_fingerprint: String,
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreSnapshotImportReport {
    pub schema_id: String,
    pub json_docs: usize,
    pub blobs: usize,
    pub json_deleted: usize,
    pub blobs_deleted: usize,
    pub events_imported: usize,
    pub events_skipped: usize,
    pub state_fingerprint: String,
    pub event_fingerprint: String,
}
