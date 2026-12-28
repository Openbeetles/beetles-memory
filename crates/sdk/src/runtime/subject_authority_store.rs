//! Clean Subject Authority Root & cross-subject sharing persistence over `MemoryStorage`.
//!
//! Enforces `registered_spaces` anti-reinit directory, Registry CAS, and Sharing journal/index
//! invariants directly via `WritePrivilege::SubjectAuthority` and OCC preconditions.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::memory::authorization::SubjectAuthorityRoot;
use bm_core::memory::{
    project_settled_turn_record, CanonicalTurnCommitmentV1, SubjectRegistry, TranscriptItemRecord,
    TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::error::SqliteVerificationFinding;
use crate::storage::schema::{
    BLOB_NAMESPACES, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    JSON_NAMESPACES, SUBJECT_AUTHORITY_NAMESPACE,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
    WritePrivilege,
};
use crate::storage::MemoryStorage;
use crate::store::sharing::{
    recall::{self, Index},
    Journal, Source, MAX_BYTES, PREFIX,
};

const DIRECTORY_KEY: &str = "registered_spaces";
const STORE_STAGE: &str = "subject_authority_store";
const AUTH_STAGE: &str = "subject_authority";

fn invalid() -> Error {
    Error::config_code(STORE_STAGE, "invalid_subject_authority")
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Canonical scoped key for a space's `SubjectAuthorityRoot`.
pub(crate) fn subject_authority_key(space: &str) -> Result<String> {
    crate::runtime::soul_store::keys::canonical_scoped_store_key(
        SUBJECT_AUTHORITY_NAMESPACE,
        &[space],
    )
}

fn encode_canonical<T: Serialize>(value: &T) -> Result<Value> {
    bm_core::compact_runtime::json::to_string(value)
        .map(Value::String)
        .map_err(|_| invalid())
}

fn decode_canonical<T: DeserializeOwned + Serialize>(value: &Value) -> Result<T> {
    let text = value.as_str().ok_or_else(invalid)?;
    let item: T = bm_core::compact_runtime::json::from_str(text).map_err(|_| invalid())?;
    if &encode_canonical(&item)? != value {
        return Err(invalid());
    }
    Ok(item)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityDirectory {
    addresses: BTreeSet<String>,
    digest: String,
}

impl AuthorityDirectory {
    fn compute_digest(&self) -> Result<String> {
        bm_core::compact_runtime::digest::digest_json_parts_hex(&[
            &"bm/authority-directory/1",
            &self.addresses,
        ])
        .map_err(|_| invalid())
    }

    fn decode(value: &Value) -> Result<Self> {
        let dir: Self = decode_canonical(value)?;
        if dir.addresses.is_empty() || dir.digest != dir.compute_digest()? {
            return Err(invalid());
        }
        Ok(dir)
    }
}

pub(crate) fn decode_authority_root(address: &str, value: &Value) -> Result<SubjectAuthorityRoot> {
    let root: SubjectAuthorityRoot = decode_canonical(value)?;
    root.validate().map_err(|_| invalid())?;
    if subject_authority_key(&root.registry.memory_space_id)? != address {
        return Err(invalid());
    }
    Ok(root)
}

pub(crate) fn decode_share_journal(key: &str, value: &Value) -> Result<Journal> {
    if value.as_str().is_none_or(|s| s.len() > MAX_BYTES) {
        return Err(invalid());
    }
    let journal: Journal = decode_canonical(value)?;
    journal.validate(key)?;
    Ok(journal)
}

pub(crate) fn decode_share_index(key: &str, value: &Value) -> Result<Index> {
    if value.as_str().is_none_or(|s| s.len() > MAX_BYTES) {
        return Err(invalid());
    }
    let index: Index = decode_canonical(value)?;
    index.validate(key)?;
    Ok(index)
}

/// Validates any JSON entry stored under `subject_authority_root`.
pub(crate) fn validate_subject_authority_entry(address: &str, value: &Value) -> Result<()> {
    if address.starts_with(recall::INDEX_PREFIX) {
        decode_share_index(address, value)?;
    } else if address.starts_with(PREFIX) {
        decode_share_journal(address, value)?;
    } else if address == DIRECTORY_KEY {
        AuthorityDirectory::decode(value)?;
    } else {
        decode_authority_root(address, value)?;
    }
    Ok(())
}

pub(crate) fn authority_changed_event(root: &SubjectAuthorityRoot, now: u64) -> MemoryStoreEvent {
    MemoryStoreEvent::authority_changed(root, now)
}

fn sharing_publication_event(journal: &Journal, now: u64) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        format!("publication:{}", journal.seal),
        MemoryStoreEventKind::MemoryPolicy,
        StoreEventScope::system("subject_publication")
            .with_memory_space(journal.memory_space_id().to_string()),
        now,
    )
    .with_content_hash(journal.seal.clone())
    .with_payload("transition", journal.transition_count().to_string())
}

fn turn_address(turn: &TranscriptTurnRecord) -> (String, String) {
    (
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        TranscriptTurnHeader::storage_key_for(&turn.key, &turn.subject, &turn.turn_id),
    )
}

pub(crate) fn turn_header_matches_record(
    header: &TranscriptTurnHeader,
    turn: &TranscriptTurnRecord,
) -> Result<bool> {
    if header.validate_header().is_err()
        || !header.turn_phase.is_settled()
        || header.key != turn.key
        || header.mounted_subject_id != turn.subject
        || header.turn_id != turn.turn_id
        || header.turn_seq != turn.sequence
        || header.lifecycle_state != turn.lifecycle_state
        || header.redaction_state != turn.redaction_state
        || header.updated_at != turn.updated_at
    {
        return Ok(false);
    }
    let header_commitment =
        CanonicalTurnCommitmentV1::from_turn_header(header).map_err(|_| invalid())?;
    let record_commitment =
        CanonicalTurnCommitmentV1::from_turn_record(turn).map_err(|_| invalid())?;
    Ok(header_commitment == record_commitment)
}

/// Clean repository for `subject_authority_root` and cross-subject sharing journals/indexes.
pub(crate) fn validate_mounted_authority_in_snapshot(
    snap: &dyn StorageSnapshot,
    expected: &SubjectAuthorityRoot,
) -> Result<()> {
    let address = subject_authority_key(&expected.registry.memory_space_id)?;
    let encoded = encode_canonical(expected)?;
    if snap
        .get_json(SUBJECT_AUTHORITY_NAMESPACE, &address)?
        .as_ref()
        != Some(&encoded)
    {
        return Err(Error::conflict(STORE_STAGE, "stale_subject_authority"));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct SubjectAuthorityStore {
    storage: MemoryStorage,
}

impl SubjectAuthorityStore {
    pub(crate) fn new(storage: MemoryStorage) -> Self {
        Self { storage }
    }

    pub(crate) fn subject_authority_precondition(
        root: &SubjectAuthorityRoot,
    ) -> Result<Precondition> {
        Ok(Precondition::JsonExact {
            namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
            key: subject_authority_key(&root.registry.memory_space_id)?,
            expected: encode_canonical(root)?,
        })
    }

    pub(crate) fn has_directory(&self) -> Result<bool> {
        self.storage.with_snapshot(|snap| {
            let dir = snap
                .get_json(SUBJECT_AUTHORITY_NAMESPACE, DIRECTORY_KEY)?
                .as_ref()
                .map(AuthorityDirectory::decode)
                .transpose()?;
            Ok(dir.is_some())
        })
    }

    pub(crate) fn read_root(&self, space: &str) -> Result<Option<SubjectAuthorityRoot>> {
        let address = subject_authority_key(space)?;
        self.storage.with_snapshot(|snap| {
            let registered = snap
                .get_json(SUBJECT_AUTHORITY_NAMESPACE, DIRECTORY_KEY)?
                .as_ref()
                .map(AuthorityDirectory::decode)
                .transpose()?
                .is_some_and(|dir| dir.addresses.contains(&address));
            match snap.get_json(SUBJECT_AUTHORITY_NAMESPACE, &address)? {
                Some(value) => {
                    let root = decode_authority_root(&address, &value)?;
                    if !registered {
                        return Err(invalid());
                    }
                    Ok(Some(root))
                }
                None if registered => {
                    Err(Error::config_code(STORE_STAGE, "registered_root_missing"))
                }
                None => Ok(None),
            }
        })
    }

    pub(crate) fn validate_mounted_authority(&self, expected: &SubjectAuthorityRoot) -> Result<()> {
        self.storage
            .with_snapshot(|snap| validate_mounted_authority_in_snapshot(snap, expected))
    }

    pub(crate) fn initial_subject_root(registry: SubjectRegistry) -> Result<SubjectAuthorityRoot> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error::config_code(AUTH_STAGE, "random_unavailable"))?;
        SubjectAuthorityRoot::new(registry, u64::from_le_bytes(bytes))
            .map_err(|_| Error::config_code(AUTH_STAGE, "invalid_initial_registry"))
    }

    pub(crate) fn initialize_subject_registry(
        &self,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        if let Some(current) = self.read_root(&registry.memory_space_id)? {
            return if current.registry == registry {
                Ok(current)
            } else {
                Err(Error::conflict(AUTH_STAGE, "registry_expectation_mismatch"))
            };
        }
        let root = Self::initial_subject_root(registry)?;
        self.compare_exchange_authority(None, &root)?;
        Ok(root)
    }

    pub(crate) fn compare_exchange_subject_registry(
        &self,
        expected: &SubjectAuthorityRoot,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        if expected.registry == registry {
            return self
                .read_root(&registry.memory_space_id)?
                .filter(|current| current == expected)
                .ok_or_else(|| Error::conflict(AUTH_STAGE, "stale_subject_authority"));
        }
        let next = expected
            .next(registry)
            .map_err(|_| Error::config_code(AUTH_STAGE, "invalid_registry_transition"))?;
        self.compare_exchange_authority(Some(expected), &next)?;
        Ok(next)
    }

    pub(crate) fn compare_exchange_authority(
        &self,
        expected: Option<&SubjectAuthorityRoot>,
        next: &SubjectAuthorityRoot,
    ) -> Result<()> {
        if expected.is_none() {
            next.validate_initial().map_err(|_| invalid())?;
        }
        self.write_authority(expected, next, false)
    }

    pub(crate) fn bootstrap_authority(&self, next: &SubjectAuthorityRoot) -> Result<()> {
        next.validate_initial().map_err(|_| invalid())?;
        self.write_authority(None, next, true)
    }

    pub(crate) fn initialize_restored_authority(
        &self,
        live_root: &SubjectAuthorityRoot,
    ) -> Result<()> {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| invalid())?;
        let restored = live_root
            .for_new_store(u64::from_le_bytes(nonce))
            .map_err(|_| invalid())?;
        self.write_authority(None, &restored, true)
    }

    fn write_authority(
        &self,
        expected: Option<&SubjectAuthorityRoot>,
        next: &SubjectAuthorityRoot,
        bootstrap: bool,
    ) -> Result<()> {
        let address = subject_authority_key(&next.registry.memory_space_id)?;
        let mut batch = WriteBatch::new(format!("subject-authority:{}", next.digest))
            .with_privilege(WritePrivilege::SubjectAuthority);

        if let Some(previous) = expected {
            previous.validate_successor(next).map_err(|_| invalid())?;
            batch
                .preconditions
                .push(Self::subject_authority_precondition(previous)?);
        } else {
            let (existing_dir, empty_bootstrap_gen) = self.storage.with_snapshot(|snap| {
                let dir = snap
                    .get_json(SUBJECT_AUTHORITY_NAMESPACE, DIRECTORY_KEY)?
                    .as_ref()
                    .map(AuthorityDirectory::decode)
                    .transpose()?;
                if dir.is_some() {
                    return Ok((dir, None));
                }
                // First-space authority bootstrap requires an otherwise empty store
                // (only runtime-open lifecycle events are legal prior to authority init).
                for spec in JSON_NAMESPACES {
                    if !snap.list_json_prefix(spec.namespace, "")?.is_empty() {
                        return Err(Error::config_code(
                            STORE_STAGE,
                            "nonempty_store_without_authority",
                        ));
                    }
                }
                for spec in BLOB_NAMESPACES {
                    if !snap.list_blob_keys_prefix(spec.namespace, "")?.is_empty() {
                        return Err(Error::config_code(
                            STORE_STAGE,
                            "nonempty_store_without_authority",
                        ));
                    }
                }
                for event in snap.read_events()? {
                    if event.kind != MemoryStoreEventKind::RuntimeLifecycle
                        || event.scope != StoreEventScope::system("open")
                    {
                        return Err(Error::config_code(
                            STORE_STAGE,
                            "nonempty_store_without_authority",
                        ));
                    }
                }
                Ok((None, Some(snap.generation()?)))
            })?;
            let mut dir = match existing_dir {
                Some(_) if bootstrap => {
                    return Err(Error::conflict(STORE_STAGE, "already_initialized"));
                }
                Some(dir) => {
                    batch.preconditions.push(Precondition::JsonExact {
                        namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                        key: DIRECTORY_KEY.to_string(),
                        expected: encode_canonical(&dir)?,
                    });
                    dir
                }
                None => {
                    if let Some(snap_gen) = empty_bootstrap_gen {
                        batch.expected_generation = Some(snap_gen);
                    }
                    batch.preconditions.push(Precondition::JsonAbsent {
                        namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                        key: DIRECTORY_KEY.to_string(),
                    });
                    AuthorityDirectory {
                        addresses: BTreeSet::new(),
                        digest: String::new(),
                    }
                }
            };
            if !dir.addresses.insert(address.clone()) {
                return Err(Error::conflict_code(
                    STORE_STAGE,
                    "space_already_registered",
                ));
            }
            dir.digest = dir.compute_digest()?;
            batch.preconditions.push(Precondition::JsonAbsent {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: address.clone(),
            });
            batch.mutations.push(Mutation::PutJson {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: DIRECTORY_KEY.to_string(),
                value: encode_canonical(&dir)?,
            });
        }

        batch.mutations.push(Mutation::PutJson {
            namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
            key: address,
            value: encode_canonical(next)?,
        });
        if expected.is_some() {
            batch
                .mutations
                .push(Mutation::AppendEvent(authority_changed_event(
                    next,
                    current_unix_secs(),
                )));
        }
        self.storage.commit(batch)?;
        Ok(())
    }

    pub(crate) fn share_journal(&self, key: &str) -> Result<Option<Journal>> {
        self.storage
            .get_json(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|v| decode_share_journal(key, &v))
            .transpose()
    }

    pub(crate) fn fact_index(&self, key: &str) -> Result<Option<Index>> {
        self.storage
            .get_json(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|v| decode_share_index(key, &v))
            .transpose()
    }

    pub(crate) fn read_settled_turn_for_source(
        &self,
        source: &Source,
    ) -> Result<Option<Box<TranscriptTurnRecord>>> {
        self.storage
            .with_snapshot(|snap| read_settled_turn_in_snapshot(snap, source))
    }

    pub(crate) fn verify_share_read(
        &self,
        root: &SubjectAuthorityRoot,
        id: &str,
        journal: &Journal,
        turns: &[Box<TranscriptTurnRecord>],
    ) -> Result<()> {
        self.verify_share_batch(root, [(id, journal, turns)])
    }

    pub(crate) fn verify_share_batch<'a>(
        &self,
        root: &SubjectAuthorityRoot,
        reads: impl IntoIterator<Item = recall::Read<'a>>,
    ) -> Result<()> {
        let mut expected_exact = BTreeMap::new();
        let mut expected_turns = BTreeMap::<(String, String), &TranscriptTurnRecord>::new();
        expected_exact.insert(
            (
                SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                subject_authority_key(&root.registry.memory_space_id)?,
            ),
            encode_canonical(root)?,
        );
        for (id, journal, turns) in reads {
            expected_exact.insert(
                (SUBJECT_AUTHORITY_NAMESPACE.to_string(), id.to_owned()),
                encode_canonical(journal)?,
            );
            for turn in turns {
                match expected_turns.entry(turn_address(turn)) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(turn.as_ref());
                    }
                    std::collections::btree_map::Entry::Occupied(slot) => {
                        if *slot.get() != turn.as_ref() {
                            return Err(invalid());
                        }
                    }
                }
            }
        }
        self.storage.with_snapshot(|snap| {
            for ((ns, k), expected) in &expected_exact {
                if snap.get_json(ns, k)?.as_ref() != Some(expected) {
                    return Err(invalid());
                }
            }
            for ((ns, k), turn) in &expected_turns {
                let raw_header = snap.get_json(ns, k)?.ok_or_else(invalid)?;
                let header: TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value(raw_header)
                        .map_err(|_| invalid())?;
                if !turn_header_matches_record(&header, turn)? {
                    return Err(invalid());
                }
            }
            Ok(())
        })
    }

    pub(crate) fn commit_share(
        &self,
        root: &SubjectAuthorityRoot,
        key: &str,
        previous: Option<&Journal>,
        next: &Journal,
        turns: &[Box<TranscriptTurnRecord>],
        now: u64,
    ) -> Result<()> {
        next.validate(key)?;
        let encoded = encode_canonical(next)?;
        if encoded.as_str().is_none_or(|v| v.len() > next.max_bytes()) {
            return Err(invalid());
        }
        let expected_journal = match previous {
            Some(old) => Precondition::JsonExact {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: key.to_string(),
                expected: encode_canonical(old)?,
            },
            None => Precondition::JsonAbsent {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: key.to_string(),
            },
        };

        let mut batch = WriteBatch::new(format!("publication:{}", next.seal))
            .with_privilege(WritePrivilege::SubjectAuthority);
        batch
            .preconditions
            .push(Self::subject_authority_precondition(root)?);
        batch.preconditions.push(expected_journal);

        self.storage.with_snapshot(|snap| {
            for turn in turns {
                let (ns, k) = turn_address(turn);
                let raw_header = snap.get_json(&ns, &k)?.ok_or_else(invalid)?;
                let header: TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value_ref(&raw_header)
                        .map_err(|_| invalid())?;
                if !turn_header_matches_record(&header, turn)? {
                    return Err(invalid());
                }
                batch.preconditions.push(Precondition::JsonExact {
                    namespace: ns,
                    key: k,
                    expected: raw_header,
                });
            }
            Ok(())
        })?;

        batch.mutations.push(Mutation::PutJson {
            namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
            key: key.to_string(),
            value: encoded,
        });

        recall::update_index(
            previous,
            next,
            now,
            |k| self.fact_index(k),
            |k| {
                recall::withdrawn(self.share_journal(k)?, |s| {
                    self.read_settled_turn_for_source(s)?.ok_or_else(invalid)
                })
            },
            |k, old, index| {
                batch.preconditions.push(match old {
                    Some(value) => Precondition::JsonExact {
                        namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                        key: k.clone(),
                        expected: encode_canonical(&value)?,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                        key: k.clone(),
                    },
                });
                batch.mutations.push(Mutation::PutJson {
                    namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                    key: k,
                    value: encode_canonical(&index)?,
                });
                Ok(())
            },
        )?;

        batch
            .mutations
            .push(Mutation::AppendEvent(sharing_publication_event(next, now)));
        self.storage.commit(batch)?;
        Ok(())
    }
}

fn read_settled_turn_in_snapshot(
    snap: &dyn StorageSnapshot,
    source: &Source,
) -> Result<Option<Box<TranscriptTurnRecord>>> {
    let key = TranscriptTurnHeader::storage_key_for(
        &source.key,
        &source.sender.agent.owner_component(),
        &source.turn_id,
    );
    let Some(raw_header) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)? else {
        return Ok(None);
    };
    let header: TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(raw_header).map_err(|_| invalid())?;
    if header.turn_phase.is_open() {
        return Ok(None);
    }
    let mut items = Vec::new();
    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
        for seq in header.first_item_seq..=header.last_item_seq {
            let item_key =
                TranscriptItemRecord::storage_key_for(&header.key, &header.mounted_subject_id, seq);
            let Some(val) = snap.get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
            else {
                continue;
            };
            let item: TranscriptItemRecord =
                bm_core::compact_runtime::json::from_value(val).map_err(|_| invalid())?;
            if item.turn_id == header.turn_id {
                items.push(item);
            }
        }
        items.sort_by_key(|item| item.item_seq);
    }
    let record = project_settled_turn_record(&header, &items, |blob_key| {
        snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
    })
    .map_err(|_| invalid())?;
    Ok(Some(Box::new(record)))
}

/// Snapshot-backed `sharing::recall::Reader` for zero-copy read-only WAL snapshots.
pub(crate) struct SnapshotSharingReader<'a> {
    snap: &'a dyn StorageSnapshot,
}

impl<'a> SnapshotSharingReader<'a> {
    pub(crate) fn new(snap: &'a dyn StorageSnapshot) -> Self {
        Self { snap }
    }
}

impl recall::Reader for SnapshotSharingReader<'_> {
    fn index(&mut self, key: &str) -> Result<Option<Index>> {
        self.snap
            .get_json(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|v| decode_share_index(key, &v))
            .transpose()
    }

    fn journal(&mut self, key: &str) -> Result<Option<Journal>> {
        self.snap
            .get_json(SUBJECT_AUTHORITY_NAMESPACE, key)?
            .map(|v| decode_share_journal(key, &v))
            .transpose()
    }

    fn turn(&mut self, source: &Source) -> Result<Option<Box<TranscriptTurnRecord>>> {
        read_settled_turn_in_snapshot(self.snap, source)
    }
}

/// Reads and validates a `SubjectAuthorityRoot` for `space` inside an existing snapshot.
pub(crate) fn read_root_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
) -> Result<Option<SubjectAuthorityRoot>> {
    let key = subject_authority_key(space)?;
    let Some(value) = snap.get_json(SUBJECT_AUTHORITY_NAMESPACE, &key)? else {
        return Ok(None);
    };
    decode_authority_root(&key, &value).map(Some)
}

/// Verifies every entry in `SUBJECT_AUTHORITY_NAMESPACE` (directory, authority roots,
/// sharing journals, and sharing indexes) inside a single snapshot.
pub(crate) fn verify_subject_authority_in_snapshot(
    snap: &dyn StorageSnapshot,
) -> Result<Vec<SqliteVerificationFinding>> {
    let mut findings = Vec::new();
    let push_finding = |findings: &mut Vec<SqliteVerificationFinding>, stage: &'static str| {
        findings.push(SqliteVerificationFinding {
            stage,
            namespace: Some(SUBJECT_AUTHORITY_NAMESPACE.to_string()),
            row_id: None,
            derived_index: false,
        });
    };
    let rows = snap.list_json_prefix(SUBJECT_AUTHORITY_NAMESPACE, "")?;
    if rows.is_empty() {
        return Ok(findings);
    }

    let mut directory: Option<AuthorityDirectory> = None;
    let mut found_roots = BTreeSet::new();
    for (key, value) in rows {
        if key == DIRECTORY_KEY {
            match AuthorityDirectory::decode(&value) {
                Ok(dir) => directory = Some(dir),
                Err(_) => push_finding(&mut findings, "invalid_subject_authority_directory"),
            }
        } else if key.starts_with(PREFIX) {
            if decode_share_journal(&key, &value).is_err() {
                push_finding(&mut findings, "invalid_sharing_journal");
            }
        } else if key.starts_with(recall::INDEX_PREFIX) {
            if decode_share_index(&key, &value).is_err() {
                push_finding(&mut findings, "invalid_sharing_index");
            }
        } else {
            match decode_authority_root(&key, &value) {
                Ok(_) => {
                    found_roots.insert(key);
                }
                Err(_) => push_finding(&mut findings, "invalid_subject_authority_root"),
            }
        }
    }

    match directory {
        Some(dir) => {
            if dir.addresses != found_roots {
                push_finding(&mut findings, "subject_authority_directory_mismatch");
            }
        }
        None if !found_roots.is_empty() => {
            push_finding(&mut findings, "missing_subject_authority_directory");
        }
        None => {}
    }
    Ok(findings)
}
