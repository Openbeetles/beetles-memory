//! Clean Store v37 governed archive types, canonical root builder, and verified envelope codec.

use std::collections::BTreeMap;
use std::io::{self, Write};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ops::{
    GovernedScopeArchiveRootV2, MemoryArchiveScope, MemorySpaceExportRequest,
    MemorySpacePrivateMaterialPolicy, GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION,
};
use crate::runtime::perception_store::episodes::scoped_visual_media_owners;
use crate::runtime::perception_store::PERCEPTION_MEDIA_NAMESPACE;
use crate::runtime::transcript_store::catalog_state::scoped_transcript_blob_owners;
use crate::runtime::transcript_store::keys::is_valid_transcript_blob_key;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::storage::types::StoreSnapshot;

pub(crate) const ARCHIVE_ENVELOPE_SCHEMA_ID: &str = "beetle-memory.memory-space-archive.v1";
pub(crate) const ARCHIVE_ENVELOPE_SCHEMA_VERSION: u32 = 1;
const ROOT_DIGEST_DOMAIN: &str = "beetle_memory_governed_scope_archive_root_v2";
pub(crate) const ARCHIVE_CODEC_STAGE: &str = "memory_space_archive_codec";
pub(crate) const ARCHIVE_ROOT_STAGE: &str = "governed_scope_archive_root";
pub(crate) const ARCHIVE_STREAM_STAGE: &str = "memory_space_archive_stream";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ArchiveJsonRow {
    pub namespace: String,
    pub key: String,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ArchiveBlobRow {
    pub namespace: String,
    pub key: String,
    pub value: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveDataRow {
    Json(ArchiveJsonRow),
    Blob(ArchiveBlobRow),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CleanScopedArchive {
    pub root: GovernedScopeArchiveRootV2,
    pub snapshot: StoreSnapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CleanArchiveExportReport {
    pub scope: MemoryArchiveScope,
    pub private_material_policy: MemorySpacePrivateMaterialPolicy,
    pub archive: CleanScopedArchive,
    pub privacy_redactions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CleanArchiveImportReport {
    pub imported_scope: MemoryArchiveScope,
    pub archive_root: GovernedScopeArchiveRootV2,
    pub deleted_json_docs: usize,
    pub inserted_json_docs: usize,
    pub deleted_events: usize,
    pub inserted_events: usize,
}

/// Summary metrics returned by streaming `BMSCOPE\x02` export, import, and restore operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySpaceArchiveStreamReport {
    pub payload_bytes: u64,
    pub frames: u64,
    pub events: u64,
    pub sha256: String,
}

pub(crate) type CleanArchiveStreamReport = MemorySpaceArchiveStreamReport;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VerifiedArchiveEnvelopeV1 {
    pub envelope_schema_id: String,
    pub envelope_schema_version: u32,
    pub root: GovernedScopeArchiveRootV2,
    pub snapshot: StoreSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CanonicalEntryKind {
    Json,
    Event,
    Blob,
}

impl CanonicalEntryKind {
    const fn discriminant(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Event => "event",
            Self::Blob => "blob",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CanonicalArchiveEntry {
    pub kind: CanonicalEntryKind,
    pub namespace_or_plane: String,
    pub key_or_event_id: String,
    pub canonical_bytes: usize,
    pub content_sha256: String,
}

impl CanonicalArchiveEntry {
    pub(crate) fn json(namespace: &str, key: &str, value: &Value) -> Result<Self> {
        Self::from_value(CanonicalEntryKind::Json, namespace, key, value)
    }

    pub(crate) fn event(plane: &str, event_id: &str, value: &Value) -> Result<Self> {
        Self::from_value(CanonicalEntryKind::Event, plane, event_id, value)
    }

    pub(crate) fn blob(namespace: &str, key: &str, value: &[u8]) -> Result<Self> {
        require_canonical_id(namespace, "namespace_or_plane")?;
        require_canonical_id(key, "key_or_event_id")?;
        Ok(Self {
            kind: CanonicalEntryKind::Blob,
            namespace_or_plane: namespace.to_string(),
            key_or_event_id: key.to_string(),
            canonical_bytes: value.len(),
            content_sha256: format!("{:x}", Sha256::digest(value)),
        })
    }

    fn from_value(
        kind: CanonicalEntryKind,
        namespace_or_plane: &str,
        key_or_event_id: &str,
        value: &Value,
    ) -> Result<Self> {
        require_canonical_id(namespace_or_plane, "namespace_or_plane")?;
        require_canonical_id(key_or_event_id, "key_or_event_id")?;
        let (canonical_bytes, content_sha256) = canonical_json_digest(value)?;
        Ok(Self {
            kind,
            namespace_or_plane: namespace_or_plane.to_string(),
            key_or_event_id: key_or_event_id.to_string(),
            canonical_bytes,
            content_sha256,
        })
    }
}

#[derive(Default)]
struct DigestWriter {
    hash: Sha256,
    bytes: usize,
}

impl Write for DigestWriter {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(input.len())
            .ok_or_else(|| io::Error::other("archive entry length overflow"))?;
        self.hash.update(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn canonical_json_digest(value: &Value) -> Result<(usize, String)> {
    let mut writer = DigestWriter::default();
    write_canonical_json(value, &mut writer)
        .map_err(|e| Error::io("governed_scope_archive_json", e))?;
    Ok((writer.bytes, format!("{:x}", writer.hash.finalize())))
}

fn write_canonical_json(value: &Value, out: &mut impl Write) -> io::Result<()> {
    match value {
        Value::Array(items) => {
            out.write_all(b"[")?;
            for (idx, item) in items.iter().enumerate() {
                if idx != 0 {
                    out.write_all(b",")?;
                }
                write_canonical_json(item, out)?;
            }
            out.write_all(b"]")
        }
        Value::Object(fields) => {
            out.write_all(b"{")?;
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort_unstable();
            for (idx, key) in keys.into_iter().enumerate() {
                if idx != 0 {
                    out.write_all(b",")?;
                }
                serde_json::to_writer(&mut *out, key)?;
                out.write_all(b":")?;
                write_canonical_json(&fields[key], out)?;
            }
            out.write_all(b"}")
        }
        _ => Ok(serde_json::to_writer(out, value)?),
    }
}

fn require_canonical_id(value: &str, field: &str) -> Result<()> {
    if value.trim().is_empty() || value != value.trim() {
        return Err(Error::config(
            "memory_archive_scope",
            format!("{field} must be a canonical non-empty value"),
        ));
    }
    Ok(())
}

fn hash_field(hasher: &mut Sha256, field: &[u8]) {
    hasher.update((field.len() as u64).to_be_bytes());
    hasher.update(field);
}

fn scope_digest_fields(scope: &MemoryArchiveScope) -> (&'static str, &str, Option<&str>) {
    match scope {
        MemoryArchiveScope::Subject {
            memory_space_id,
            mounted_subject_id,
        } => ("subject", memory_space_id, Some(mounted_subject_id)),
        MemoryArchiveScope::SharedProgram { memory_space_id } => {
            ("shared_program", memory_space_id, None)
        }
    }
}

/// Builds a canonical Store v37 `GovernedScopeArchiveRootV2` matching the exact domain framing.
pub(crate) fn build_v37_archive_root(
    scope: MemoryArchiveScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
    entries: impl IntoIterator<Item = CanonicalArchiveEntry>,
) -> Result<GovernedScopeArchiveRootV2> {
    scope.validate()?;
    let mut entries: Vec<CanonicalArchiveEntry> = entries.into_iter().collect();
    entries.compact_sort_by(|l, r| {
        l.kind
            .cmp(&r.kind)
            .then_with(|| l.namespace_or_plane.cmp(&r.namespace_or_plane))
            .then_with(|| l.key_or_event_id.cmp(&r.key_or_event_id))
    });
    if entries.windows(2).any(|p| {
        p[0].kind == p[1].kind
            && p[0].namespace_or_plane == p[1].namespace_or_plane
            && p[0].key_or_event_id == p[1].key_or_event_id
    }) {
        return Err(Error::config(
            ARCHIVE_ROOT_STAGE,
            "archive entries contain a duplicate canonical address",
        ));
    }
    let (mut json_docs, mut events, mut blobs) = (0u64, 0u64, 0u64);
    let (mut json_bytes, mut event_bytes, mut blob_bytes) = (0u64, 0u64, 0u64);
    for entry in &entries {
        let len = u64::try_from(entry.canonical_bytes)
            .map_err(|_| Error::config(ARCHIVE_ROOT_STAGE, "entry byte count overflow"))?;
        match entry.kind {
            CanonicalEntryKind::Json => {
                json_docs = json_docs
                    .checked_add(1)
                    .ok_or_else(|| Error::config(ARCHIVE_ROOT_STAGE, "JSON count overflow"))?;
                json_bytes = json_bytes
                    .checked_add(len)
                    .ok_or_else(|| Error::config(ARCHIVE_ROOT_STAGE, "JSON byte count overflow"))?;
            }
            CanonicalEntryKind::Event => {
                events = events
                    .checked_add(1)
                    .ok_or_else(|| Error::config(ARCHIVE_ROOT_STAGE, "event count overflow"))?;
                event_bytes = event_bytes.checked_add(len).ok_or_else(|| {
                    Error::config(ARCHIVE_ROOT_STAGE, "event byte count overflow")
                })?;
            }
            CanonicalEntryKind::Blob => {
                blobs = blobs
                    .checked_add(1)
                    .ok_or_else(|| Error::config(ARCHIVE_ROOT_STAGE, "blob count overflow"))?;
                blob_bytes = blob_bytes
                    .checked_add(len)
                    .ok_or_else(|| Error::config(ARCHIVE_ROOT_STAGE, "blob byte count overflow"))?;
            }
        }
    }
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, ROOT_DIGEST_DOMAIN.as_bytes());
    hash_field(
        &mut hasher,
        &GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION.to_be_bytes(),
    );
    hash_field(&mut hasher, STORE_SCHEMA_ID.as_bytes());
    hash_field(&mut hasher, &STORE_SCHEMA_VERSION.to_be_bytes());
    let (kind, space, subject) = scope_digest_fields(&scope);
    hash_field(&mut hasher, kind.as_bytes());
    hash_field(&mut hasher, space.as_bytes());
    hash_field(&mut hasher, subject.unwrap_or_default().as_bytes());
    hash_field(
        &mut hasher,
        if private_material_policy.includes_private() {
            b"include_private"
        } else {
            b"exclude_private"
        },
    );
    for count in [
        json_docs,
        events,
        blobs,
        json_bytes,
        event_bytes,
        blob_bytes,
    ] {
        hash_field(&mut hasher, &count.to_be_bytes());
    }
    for entry in &entries {
        hash_field(&mut hasher, entry.kind.discriminant().as_bytes());
        hash_field(&mut hasher, entry.namespace_or_plane.as_bytes());
        hash_field(&mut hasher, entry.key_or_event_id.as_bytes());
        let bytes = u64::try_from(entry.canonical_bytes)
            .map_err(|_| Error::config(ARCHIVE_ROOT_STAGE, "entry byte count overflow"))?;
        hash_field(&mut hasher, &bytes.to_be_bytes());
        hash_field(&mut hasher, entry.content_sha256.as_bytes());
    }
    Ok(GovernedScopeArchiveRootV2 {
        schema_version: GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION,
        store_schema_id: STORE_SCHEMA_ID.to_string(),
        store_schema_version: STORE_SCHEMA_VERSION,
        scope,
        private_material_policy,
        json_doc_count: json_docs,
        event_count: events,
        blob_count: blobs,
        json_bytes,
        event_bytes,
        blob_bytes,
        closure_sha256: format!("{:x}", hasher.finalize()),
    })
}

pub(crate) fn require_visual_archive_scope(request: &MemorySpaceExportRequest) -> Result<()> {
    if request.private_material_policy != MemorySpacePrivateMaterialPolicy::IncludePrivate
        || !matches!(request.scope, MemoryArchiveScope::Subject { .. })
    {
        return Err(Error::config(
            "memory_space_export",
            "explicit visual media export requires a private subject scope",
        ));
    }
    Ok(())
}

pub(crate) fn empty_v37_snapshot() -> StoreSnapshot {
    StoreSnapshot {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        json: BTreeMap::new(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    }
}

pub(crate) fn governed_scope_archive_root_from_snapshot(
    snapshot: &StoreSnapshot,
    scope: MemoryArchiveScope,
    private_material_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<GovernedScopeArchiveRootV2> {
    if !snapshot.blobs.is_empty() && !private_material_policy.includes_private() {
        return Err(Error::config(
            ARCHIVE_ROOT_STAGE,
            "visual or transcript media requires an explicit private archive",
        ));
    }
    let flat_docs: Vec<(&str, &str, &Value)> = snapshot
        .json
        .iter()
        .flat_map(|(ns, map)| map.iter().map(move |(k, v)| (ns.as_str(), k.as_str(), v)))
        .collect();
    let media_owners = scoped_visual_media_owners(
        scope.memory_space_id(),
        scope.mounted_subject_id(),
        &flat_docs,
    )?;
    let empty_items = BTreeMap::new();
    let transcript_items = snapshot
        .json
        .get(crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
        .unwrap_or(&empty_items);
    let transcript_blob_owners = scoped_transcript_blob_owners(transcript_items)?;
    let total_blobs: usize = snapshot.blobs.values().map(BTreeMap::len).sum();
    if media_owners
        .len()
        .saturating_add(transcript_blob_owners.len())
        != total_blobs
    {
        return Err(Error::config(
            ARCHIVE_ROOT_STAGE,
            "archive omits or adds an owned blob",
        ));
    }
    let mut entries = Vec::with_capacity(flat_docs.len().saturating_add(snapshot.events.len()));
    for (ns, key, value) in flat_docs {
        entries.push(CanonicalArchiveEntry::json(ns, key, value)?);
    }
    for event in &snapshot.events {
        let val = bm_core::compact_runtime::json::to_value(event)
            .map_err(|e| Error::config(ARCHIVE_ROOT_STAGE, e.to_string()))?;
        entries.push(CanonicalArchiveEntry::event(
            &event.plane,
            &event.event_id,
            &val,
        )?);
    }
    for (ns, map) in &snapshot.blobs {
        for (key, bytes) in map {
            if ns == PERCEPTION_MEDIA_NAMESPACE {
                let owner = media_owners.get(key).ok_or_else(|| {
                    Error::config(ARCHIVE_ROOT_STAGE, "blob has no typed visual owner")
                })?;
                if bytes.len() != owner.byte_len
                    || format!("sha256:{:x}", Sha256::digest(bytes)) != owner.sha256
                {
                    return Err(Error::config(
                        ARCHIVE_ROOT_STAGE,
                        "visual media bytes differ from their typed owner",
                    ));
                }
            } else if ns == CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE {
                let (byte_len, sha256) = transcript_blob_owners.get(key).ok_or_else(|| {
                    Error::config(
                        ARCHIVE_ROOT_STAGE,
                        "blob has no typed transcript item owner",
                    )
                })?;
                if !is_valid_transcript_blob_key(key)
                    || bytes.len() as u64 != *byte_len
                    || format!("{:x}", Sha256::digest(bytes)) != *sha256
                {
                    return Err(Error::config(
                        ARCHIVE_ROOT_STAGE,
                        "transcript blob bytes differ from their typed item owner",
                    ));
                }
            } else {
                return Err(Error::config(
                    ARCHIVE_ROOT_STAGE,
                    "blob namespace is not allowed in governed archive",
                ));
            }
            entries.push(CanonicalArchiveEntry::blob(ns, key, bytes)?);
        }
    }
    build_v37_archive_root(scope, private_material_policy, entries)
}

pub(crate) fn verify_archive_closure(
    root: &GovernedScopeArchiveRootV2,
    snapshot: &StoreSnapshot,
) -> Result<()> {
    if root.schema_version != GOVERNED_SCOPE_ARCHIVE_ROOT_SCHEMA_VERSION
        || root.store_schema_id != STORE_SCHEMA_ID
        || root.store_schema_version != STORE_SCHEMA_VERSION
        || snapshot.schema_id != STORE_SCHEMA_ID
        || snapshot.schema_version != STORE_SCHEMA_VERSION
    {
        return Err(Error::config(
            ARCHIVE_CODEC_STAGE,
            "archive schema identity or version does not match Store v37 contract",
        ));
    }
    root.scope.validate()?;
    super::disclosure::validate_public_procedural_archive_boundary(snapshot)?;
    super::disclosure::ensure_archive_policy_boundary(snapshot, root.private_material_policy)?;
    let recomputed = governed_scope_archive_root_from_snapshot(
        snapshot,
        root.scope.clone(),
        root.private_material_policy,
    )?;
    if &recomputed != root {
        return Err(Error::config(
            ARCHIVE_CODEC_STAGE,
            "archive root does not match its canonical payload closure",
        ));
    }
    Ok(())
}

pub(crate) fn verified_archive_envelope(
    archive: &CleanScopedArchive,
) -> Result<VerifiedArchiveEnvelopeV1> {
    verify_archive_closure(&archive.root, &archive.snapshot)?;
    Ok(VerifiedArchiveEnvelopeV1 {
        envelope_schema_id: ARCHIVE_ENVELOPE_SCHEMA_ID.to_string(),
        envelope_schema_version: ARCHIVE_ENVELOPE_SCHEMA_VERSION,
        root: archive.root.clone(),
        snapshot: archive.snapshot.clone(),
    })
}

pub(crate) fn encode_verified_archive(archive: &CleanScopedArchive) -> Result<Vec<u8>> {
    let envelope = verified_archive_envelope(archive)?;
    bm_core::compact_runtime::json::to_vec(&envelope)
        .map_err(|e| Error::config(ARCHIVE_CODEC_STAGE, e.to_string()))
}

pub(crate) fn admit_archive_envelope(
    envelope: VerifiedArchiveEnvelopeV1,
) -> Result<CleanScopedArchive> {
    if envelope.envelope_schema_id != ARCHIVE_ENVELOPE_SCHEMA_ID
        || envelope.envelope_schema_version != ARCHIVE_ENVELOPE_SCHEMA_VERSION
    {
        return Err(Error::config(
            ARCHIVE_CODEC_STAGE,
            "unsupported memory space archive envelope schema",
        ));
    }
    verify_archive_closure(&envelope.root, &envelope.snapshot)?;
    Ok(CleanScopedArchive {
        root: envelope.root,
        snapshot: envelope.snapshot,
    })
}

pub(crate) fn decode_verified_archive(bytes: &[u8]) -> Result<CleanScopedArchive> {
    let envelope: VerifiedArchiveEnvelopeV1 = bm_core::compact_runtime::json::from_slice(bytes)
        .map_err(|e| Error::config(ARCHIVE_CODEC_STAGE, e.to_string()))?;
    admit_archive_envelope(envelope)
}
