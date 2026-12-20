use super::*;
use bm_core::memory::authorization::SubjectAuthorityRoot;
use serde_json::Value;

pub(in crate::store_internal) const NAMESPACE: &str = "subject_authority_root";
const DIRECTORY: &str = "registered_spaces";
const STAGE: &str = "subject_authority_store";

/// Only the CAS planner can construct this capability. Ordinary transactions may
/// read an authority document as a precondition but may never replace it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::store_internal) struct AuthorityWrite {
    pub(in crate::store_internal) first_space: bool,
    _seal: (),
}

fn invalid() -> Error {
    Error::config_code(STAGE, "invalid_subject_authority")
}

pub(in crate::store_internal) fn key(space: &str) -> Result<String> {
    crate::store_internal::schema::canonical_scoped_store_key(NAMESPACE, &[space])
}

// The engine retains the mutation, touched image and exact preconditions at
// once. A canonical JSON string keeps each document in one allocation instead
// of replicating a nested Value tree for every registry row.
fn encode(value: &impl serde::Serialize) -> Result<Value> {
    bm_core::compact_runtime::json::to_string(value)
        .map(Value::String)
        .map_err(|_| invalid())
}

fn decode<T: serde::de::DeserializeOwned + serde::Serialize>(value: &Value) -> Result<T> {
    let text = value.as_str().ok_or_else(invalid)?;
    let item: T = bm_core::compact_runtime::json::from_str(text).map_err(|_| invalid())?;
    if &encode(&item)? != value {
        return Err(invalid());
    }
    Ok(item)
}

// A lost root is never an invitation to initialize a previously registered
// space. Keep only the opaque addresses, never a second copy of permissions.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Directory {
    addresses: std::collections::BTreeSet<String>,
    digest: String,
}

impl Directory {
    fn digest(&self) -> Result<String> {
        bm_core::compact_runtime::digest::digest_json_parts_hex(&[
            &"bm/authority-directory/1",
            &self.addresses,
        ])
        .map_err(|_| invalid())
    }

    fn decode(value: &Value) -> Result<Self> {
        let directory: Self = decode(value)?;
        if directory.addresses.is_empty() || directory.digest != directory.digest()? {
            return Err(invalid());
        }
        Ok(directory)
    }
}

pub(in crate::store_internal) fn decode_root(
    address: &str,
    value: &Value,
) -> Result<SubjectAuthorityRoot> {
    let root: SubjectAuthorityRoot = decode(value)?;
    root.validate().map_err(|_| invalid())?;
    if key(&root.registry.memory_space_id)? != address {
        return Err(invalid());
    }
    Ok(root)
}

pub(in crate::store_internal) fn validate(address: &str, value: &Value) -> Result<()> {
    if address.starts_with(recall::INDEX_PREFIX) {
        decode_index(address, value)?;
    } else if address.starts_with(PREFIX) {
        decode_share(address, value)?;
    } else if address == DIRECTORY {
        Directory::decode(value)?;
    } else {
        decode_root(address, value)?;
    }
    Ok(())
}

impl StorePlatform {
    pub(crate) fn shares_engine_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.engine, &other.engine)
    }

    pub(crate) fn with_subject_authority(mut self, root: Arc<SubjectAuthorityRoot>) -> Self {
        self.subject_authority = Some(root);
        self
    }

    pub(crate) fn check_mounted_authority(&self) -> Result<()> {
        let root = self.subject_authority.as_deref().ok_or_else(invalid)?;
        validate_mounted_authority(Some(root), |namespace, key| {
            self.engine.get_json_value(namespace, key)
        })
    }

    fn authority_directory(&self) -> Result<Option<Directory>> {
        self.engine
            .get_json_value(NAMESPACE, DIRECTORY)?
            .as_ref()
            .map(Directory::decode)
            .transpose()
    }

    pub(crate) fn has_subject_authority_directory(&self) -> Result<bool> {
        Ok(self.authority_directory()?.is_some())
    }

    pub(crate) fn read_subject_authority(
        &self,
        space: &str,
    ) -> Result<Option<SubjectAuthorityRoot>> {
        let address = key(space)?;
        let registered = self
            .authority_directory()?
            .is_some_and(|dir| dir.addresses.contains(&address));
        match self.engine.get_json_value(NAMESPACE, &address)? {
            Some(value) => {
                let root = decode_root(&address, &value)?;
                // An initial registration can commit between the two reads.
                if !registered
                    && !self
                        .authority_directory()?
                        .is_some_and(|dir| dir.addresses.contains(&address))
                {
                    return Err(invalid());
                }
                Ok(Some(root))
            }
            None if registered => Err(Error::config_code(STAGE, "registered_root_missing")),
            None => Ok(None),
        }
    }

    pub(crate) fn subject_authority_precondition(
        root: &SubjectAuthorityRoot,
    ) -> Result<StoreJsonPrecondition> {
        Ok(StoreJsonPrecondition::Exact {
            namespace: NAMESPACE.into(),
            key: key(&root.registry.memory_space_id)?,
            value: encode(root)?,
        })
    }

    pub(crate) fn compare_exchange_subject_authority(
        &self,
        expected: Option<&SubjectAuthorityRoot>,
        next: &SubjectAuthorityRoot,
    ) -> Result<()> {
        if expected.is_none() {
            next.validate_initial().map_err(|_| invalid())?;
        }
        self.write_authority(expected, next, false)
    }

    pub(crate) fn bootstrap_subject_authority(&self, next: &SubjectAuthorityRoot) -> Result<()> {
        next.validate_initial().map_err(|_| invalid())?;
        self.write_authority(None, next, true)
    }

    #[cfg(feature = "sqlite-store")]
    pub(crate) fn initialize_restored_authority(&self, live: &StorePlatform) -> Result<()> {
        let root = live.subject_authority.as_deref().ok_or_else(invalid)?;
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|_| invalid())?;
        let restored = root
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
        let address = key(&next.registry.memory_space_id)?;
        let mut checks = Vec::new();
        let mut mutations = Vec::new();
        let mut first_space = false;
        if let Some(previous) = expected {
            previous.validate_successor(next).map_err(|_| invalid())?;
            checks.push(Self::subject_authority_precondition(previous)?);
        } else {
            let mut directory = match self.authority_directory()? {
                Some(_) if bootstrap => return Err(Error::conflict(STAGE, "already_initialized")),
                Some(directory) => {
                    checks.push(StoreJsonPrecondition::Exact {
                        namespace: NAMESPACE.into(),
                        key: DIRECTORY.into(),
                        value: encode(&directory)?,
                    });
                    directory
                }
                None => {
                    first_space = true;
                    checks.push(StoreJsonPrecondition::Absent {
                        namespace: NAMESPACE.into(),
                        key: DIRECTORY.into(),
                    });
                    Directory {
                        addresses: Default::default(),
                        digest: String::new(),
                    }
                }
            };
            if !directory.addresses.insert(address.clone()) {
                return Err(Error::config_code(
                    "memory_write_transaction_precondition_conflict",
                    "space_already_registered",
                ));
            }
            directory.digest = directory.digest()?;
            checks.push(StoreJsonPrecondition::Absent {
                namespace: NAMESPACE.into(),
                key: address.clone(),
            });
            mutations.push(StoreEngineMutation::PutJson {
                namespace: NAMESPACE.into(),
                key: DIRECTORY.into(),
                value: encode(&directory)?,
            });
        }
        mutations.push(StoreEngineMutation::PutJson {
            namespace: NAMESPACE.into(),
            key: address,
            value: encode(next)?,
        });
        if expected.is_some() {
            mutations.push(StoreEngineMutation::AppendEvent {
                event: Box::new(MemoryStoreEvent::authority_changed(
                    next,
                    current_unix_secs(),
                )),
            });
        }
        let request = StoreTransactionRequest::new(
            format!("subject-authority:{}", next.digest),
            checks,
            mutations,
            None,
        )
        .with_authority_write(AuthorityWrite {
            first_space,
            _seal: (),
        });
        let admission = self.current_store_transaction_admission()?;
        self.engine
            .commit_transaction_admitted(&request, &admission)
            .map(|_| ())
    }
}

pub(in crate::store_internal) fn reject_replacement<'a>(
    namespaces: impl Iterator<Item = &'a str>,
    documents: &'a [StoreSnapshotJsonDoc],
) -> Result<()> {
    if namespaces
        .chain(documents.iter().map(|d| d.namespace.as_str()))
        .any(|ns| ns == NAMESPACE)
    {
        return Err(Error::config_code(STAGE, "authority_archive_forbidden"));
    }
    Ok(())
}

// Store open emits an event before the first builder can initialize authority.
// Such operational metadata alone does not turn an empty store into a used one.
pub(in crate::store_internal) fn require_bootstrap_event(event: &MemoryStoreEvent) -> Result<()> {
    if event.kind != MemoryStoreEventKind::RuntimeLifecycle
        || event.scope != StoreEventScope::system("open")
    {
        return Err(Error::config_code(
            STAGE,
            "nonempty_store_without_authority",
        ));
    }
    Ok(())
}

pub(in crate::store_internal) fn validate_live_authority(
    admission: &StoreTransactionAdmission,
    read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    validate_mounted_authority(admission.subject_authority.as_deref(), read_json)
}

pub(super) fn validate_mounted_authority(
    expected: Option<&SubjectAuthorityRoot>,
    mut read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    if let Some(root) = expected {
        let address = key(&root.registry.memory_space_id)?;
        if read_json(NAMESPACE, &address)?.as_ref() != Some(&encode(root)?) {
            return Err(Error::conflict(STAGE, "stale_subject_authority"));
        }
    }
    Ok(())
}

pub(in crate::store_internal) fn validate_scoped_replacement(
    admission: &StoreTransactionAdmission,
    request: &StoreScopedProjectionReplaceRequest,
    mut read_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    reject_replacement(
        request.json_namespaces.iter().map(String::as_str),
        &request.json_docs,
    )?;
    validate_live_authority(admission, &mut read_json)?;
    crate::store_internal::transaction::validate_visual_archive_import_against_live(
        request, read_json,
    )
}

use crate::store::sharing::{
    recall::{self, Index},
    Journal, Source, MAX_BYTES, PREFIX,
};
use bm_core::memory::TranscriptTurnRecord;
impl StorePlatform {
    pub(crate) fn share_source(&self, i: &Source) -> Result<Box<TranscriptTurnRecord>> {
        self.get_turn(&i.key, &i.sender.agent.owner_component(), &i.turn_id)?
            .map(Box::new)
            .ok_or_else(invalid)
    }
    pub(crate) fn share_journal(&self, key: &str) -> Result<Option<Journal>> {
        self.engine
            .get_json_value(NAMESPACE, key)?
            .map(|v| decode_share(key, &v))
            .transpose()
    }

    pub(crate) fn fact_index(&self, key: &str) -> Result<Option<Index>> {
        self.engine
            .get_json_value(NAMESPACE, key)?
            .map(|v| decode_index(key, &v))
            .transpose()
    }
    pub(crate) fn mounted_share_root(&self) -> Result<&SubjectAuthorityRoot> {
        self.subject_authority.as_deref().ok_or_else(invalid)
    }
    pub(crate) fn verify_share_read(
        &self,
        root: &SubjectAuthorityRoot,
        id: &str,
        j: &Journal,
        turns: &[Box<TranscriptTurnRecord>],
    ) -> Result<()> {
        self.verify_share_batch(root, [(id, j, turns)])
    }
    // Linearize all local hits together. Two facts can cite the same turn.
    pub(crate) fn verify_share_batch<'a>(
        &self,
        root: &SubjectAuthorityRoot,
        reads: impl IntoIterator<Item = recall::Read<'a>>,
    ) -> Result<()> {
        let mut expected_exact = std::collections::BTreeMap::new();
        let mut expected_turns =
            std::collections::BTreeMap::<(String, String), &TranscriptTurnRecord>::new();
        expected_exact.insert(
            (NAMESPACE.to_owned(), key(&root.registry.memory_space_id)?),
            encode(root)?,
        );
        for (id, j, turns) in reads {
            expected_exact.insert((NAMESPACE.to_owned(), id.to_owned()), encode(j)?);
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
        let addresses = expected_exact
            .keys()
            .chain(expected_turns.keys())
            .cloned()
            .collect::<Vec<_>>();
        let rows = self
            .engine
            .read_consistent_known_keys(&addresses, &[], false, self.capacity)?;
        for ((ns, k), value) in expected_exact {
            if !rows
                .json
                .iter()
                .any(|r| r.namespace == ns && r.key == k && r.value.as_ref() == Some(&value))
            {
                return Err(invalid());
            }
        }
        for ((ns, k), turn) in expected_turns {
            let Some(raw_header) = rows
                .json
                .iter()
                .find(|r| r.namespace == ns && r.key == k)
                .and_then(|r| r.value.as_ref())
            else {
                return Err(invalid());
            };
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(raw_header.clone())
                    .map_err(|_| invalid())?;
            if !turn_header_matches_record(&header, turn)? {
                return Err(invalid());
            }
        }
        Ok(())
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
        let expected = match previous {
            Some(old) => StoreJsonPrecondition::Exact {
                namespace: NAMESPACE.into(),
                key: key.into(),
                value: encode(old)?,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: NAMESPACE.into(),
                key: key.into(),
            },
        };

        next.validate(key)?;
        let encoded = encode(next)?;
        if encoded.as_str().is_none_or(|v| v.len() > next.max_bytes()) {
            return Err(invalid());
        }
        let mut checks = vec![Self::subject_authority_precondition(root)?, expected];
        for turn in turns {
            let (namespace, key) = turn_address(turn);
            let raw_header = self
                .engine
                .get_json_value(&namespace, &key)?
                .ok_or_else(invalid)?;
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(raw_header.clone())
                    .map_err(|_| invalid())?;
            if !turn_header_matches_record(&header, turn)? {
                return Err(invalid());
            }
            checks.push(StoreJsonPrecondition::Exact {
                namespace,
                key,
                value: raw_header,
            });
        }
        let mut mutations = vec![StoreEngineMutation::PutJson {
            namespace: NAMESPACE.into(),
            key: key.into(),
            value: encoded,
        }];
        recall::update_index(
            previous,
            next,
            now,
            |k| self.fact_index(k),
            |k| recall::withdrawn(self.share_journal(k)?, |s| self.share_source(s)),
            |k, old, index| {
                checks.push(match old {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: NAMESPACE.into(),
                        key: k.clone(),
                        value: encode(&value)?,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: NAMESPACE.into(),
                        key: k.clone(),
                    },
                });
                mutations.push(StoreEngineMutation::PutJson {
                    namespace: NAMESPACE.into(),
                    key: k,
                    value: encode(&index)?,
                });
                Ok(())
            },
        )?;
        mutations.push(StoreEngineMutation::AppendEvent {
            event: Box::new(next.event(now)),
        });
        let request = StoreTransactionRequest::new(
            format!("publication:{}", next.seal),
            checks,
            mutations,
            None,
        )
        .with_authority_write(AuthorityWrite {
            first_space: false,
            _seal: (),
        });
        self.engine
            .commit_transaction_admitted(&request, &self.current_store_transaction_admission()?)
            .map(|_| ())
    }
}
fn decode_share(key: &str, v: &Value) -> Result<Journal> {
    if v.as_str().is_none_or(|s| s.len() > MAX_BYTES) {
        return Err(invalid());
    }
    let j: Journal = decode(v)?;
    j.validate(key)?;
    Ok(j)
}

fn turn_address(t: &TranscriptTurnRecord) -> (String, String) {
    (
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        bm_core::memory::TranscriptTurnHeader::storage_key_for(&t.key, &t.subject, &t.turn_id),
    )
}
fn turn_header_matches_record(
    header: &bm_core::memory::TranscriptTurnHeader,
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
    let header_commitment = bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(header)
        .map_err(|_| invalid())?;
    let record_commitment = bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(turn)
        .map_err(|_| invalid())?;
    Ok(header_commitment == record_commitment)
}
fn decode_index(key: &str, value: &Value) -> Result<Index> {
    if value.as_str().is_none_or(|v| v.len() > MAX_BYTES) {
        return Err(invalid());
    }
    let index: Index = decode(value)?;
    index.validate(key)?;
    Ok(index)
}

impl recall::Reader for RecallImmutableReadContext<'_> {
    fn index(&mut self, key: &str) -> Result<Option<Index>> {
        self.read_json_value(NAMESPACE, key)?
            .map(|v| decode_index(key, &v))
            .transpose()
    }
    fn journal(&mut self, key: &str) -> Result<Option<Journal>> {
        self.read_json_value(NAMESPACE, key)?
            .map(|v| decode_share(key, &v))
            .transpose()
    }
    fn turn(&mut self, s: &Source) -> Result<Option<Box<TranscriptTurnRecord>>> {
        use crate::store_internal::unified_transcript::{
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        };
        let key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &s.key,
            &s.sender.agent.owner_component(),
            &s.turn_id,
        );
        let Some(header): Option<bm_core::memory::TranscriptTurnHeader> =
            self.read_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        if header.turn_phase.is_open() {
            return Ok(None);
        }
        let mut items = Vec::new();
        if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
            let item_addresses: Vec<(String, String)> = (header.first_item_seq
                ..=header.last_item_seq)
                .map(|seq| {
                    (
                        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        bm_core::memory::TranscriptItemRecord::storage_key_for(
                            &header.key,
                            &header.mounted_subject_id,
                            seq,
                        ),
                    )
                })
                .collect();
            for ((_, _), raw) in self.read_json_values(&item_addresses)? {
                let Some(val) = raw else {
                    continue;
                };
                let item: bm_core::memory::TranscriptItemRecord =
                    bm_core::compact_runtime::json::from_value(val).map_err(|_| invalid())?;
                if item.turn_id == header.turn_id {
                    items.push(item);
                }
            }
            items.sort_by_key(|item| item.item_seq);
        }
        let record = bm_core::memory::project_settled_turn_record(&header, &items, |blob_key| {
            self.read_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
        })
        .map_err(|_| invalid())?;
        Ok(Some(Box::new(record)))
    }
}
