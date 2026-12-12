//! The persisted root owns the registry. The in-process epoch only invalidates
//! mounted stamps, including after an interrupted publication or recovery.
use super::*;
use bm_core::memory::{
    authorization::{ReadStamp, SubjectAuthorityRoot},
    SubjectRegistry,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    RwLockReadGuard, RwLockWriteGuard,
};

const NS: &str = "subject_authority_root";
const STAGE: &str = "subject_authority_store";

pub(super) struct Binding {
    stamp: ReadStamp,
    checked: AtomicUsize,
}

fn denied() -> Error {
    Error::config_code(STAGE, "invalid_authority_root")
}
fn stale() -> Error {
    Error::conflict(STAGE, "subject authority changed; remount required")
}

impl CompactEspStore {
    fn authority_writer(&self) -> Result<RwLockWriteGuard<'_, usize>> {
        self.core.gates.authority.write().map_err(|_| denied())
    }

    fn raw_root(&self, space: &str) -> Result<Option<SubjectAuthorityRoot>> {
        if space.is_empty() || space.trim() != space {
            return Err(denied());
        }
        let key = Self::authority_key(space);
        // One directory entry per space keeps lookup bounded, without scanning
        // all registrations or allowing a missing root to be provisioned anew.
        let marker = self.raw_locked(NS, &format!("space:{key}"), usize::MAX)?;
        let (bytes, stamp) = match (self.raw_locked(NS, &key, usize::MAX)?, marker) {
            (None, None) => return Ok(None),
            (Some(bytes), Some(marker)) => (
                bytes,
                bm_core::compact_runtime::json::from_slice::<ReadStamp>(&marker)
                    .map_err(|_| denied())?,
            ),
            _ => return Err(denied()),
        };
        let root: SubjectAuthorityRoot =
            bm_core::compact_runtime::json::from_slice(&bytes).map_err(|_| denied())?;
        if root.registry.memory_space_id != space
            || root.store_incarnation != self.core.incarnation
            || root.read_stamp() != stamp
        {
            return Err(denied());
        }
        root.validate().map_err(|_| denied())?;
        Ok(Some(root))
    }

    fn authority_key(space: &str) -> String {
        super::super::soul_ops::bare_hex_sha256("esp_subject_authority", &[space.as_bytes()])
    }

    pub(in super::super) fn authority_guard(&self) -> Result<RwLockReadGuard<'_, usize>> {
        let guard = self.core.gates.authority.read().map_err(|_| denied())?;
        if let Some(binding) = &self.binding {
            if binding.checked.load(Ordering::Relaxed) != *guard {
                let current = self.raw_root(&binding.stamp.space_id)?.ok_or_else(stale)?;
                if current.read_stamp() != binding.stamp {
                    return Err(stale());
                }
                binding.checked.store(*guard, Ordering::Relaxed);
            }
        }
        Ok(guard)
    }

    pub(in super::super) fn ensure_subject_authority(&self) -> Result<()> {
        drop(self.authority_guard()?);
        Ok(())
    }

    pub(in super::super) fn bound_authority_digest(&self) -> Result<&str> {
        Ok(&self
            .binding
            .as_ref()
            .ok_or_else(denied)?
            .stamp
            .authority_digest)
    }

    pub(crate) fn subject_authority_root(
        &self,
        space_id: &str,
    ) -> Result<Option<SubjectAuthorityRoot>> {
        self.refresh_runtime_resource_snapshot_if_stale(now_unix_secs())?;
        let _guard = self.authority_guard()?;
        self.raw_root(space_id)
    }

    fn publish_root(&self, root: &SubjectAuthorityRoot, epoch: &mut usize) -> Result<()> {
        let key = Self::authority_key(&root.registry.memory_space_id);
        let put = Self::put_json_serialized(NS, &key, root)?;
        let marker = Self::put_json_serialized(NS, &format!("space:{key}"), &root.read_stamp())?;
        *epoch = epoch.checked_add(1).ok_or_else(denied)?;
        let events = if root.revision > 1 {
            vec![MemoryStoreEvent::authority_changed(root, now_unix_secs())]
        } else {
            Vec::new()
        };
        self.apply_locked(vec![put, marker], events, WritePurpose::Ordinary)
    }

    fn initialized(&self) -> Result<(bool, bool)> {
        if let Some(pages) = &self.core.flash {
            return pages.registry_presence(NS);
        }
        let state = self.core.state.lock().map_err(|_| denied())?;
        Ok((
            !state.json.is_empty(),
            state.json.keys().any(|(ns, _)| ns == NS),
        ))
    }

    fn initialize_locked(
        &self,
        registry: SubjectRegistry,
        explicit: bool,
        epoch: &mut usize,
    ) -> Result<SubjectAuthorityRoot> {
        let (nonempty, has_root) = self.initialized()?;
        if nonempty && (!explicit || !has_root) {
            return Err(Error::config_code(
                STAGE,
                "explicit_space_initialization_required",
            ));
        }
        let root =
            SubjectAuthorityRoot::new(registry, self.core.incarnation).map_err(|_| denied())?;
        self.publish_root(&root, epoch)?;
        Ok(root)
    }

    pub(crate) fn initialize_subject_registry(
        &self,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        self.refresh_runtime_resource_snapshot_if_stale(now_unix_secs())?;
        let mut epoch = self.authority_writer()?;
        if let Some(root) = self.raw_root(&registry.memory_space_id)? {
            return if root.registry == registry {
                Ok(root)
            } else {
                Err(stale())
            };
        }
        self.initialize_locked(registry, true, &mut epoch)
    }

    pub(crate) fn compare_exchange_subject_registry(
        &self,
        expected: &SubjectAuthorityRoot,
        registry: SubjectRegistry,
    ) -> Result<SubjectAuthorityRoot> {
        self.refresh_runtime_resource_snapshot_if_stale(now_unix_secs())?;
        let mut epoch = self.authority_writer()?;
        let root = self
            .raw_root(&expected.registry.memory_space_id)?
            .ok_or_else(stale)?;
        if &root != expected {
            return Err(stale());
        }
        if root.registry == registry {
            return Ok(root);
        }
        let next = root.next(registry).map_err(|_| denied())?;
        self.publish_root(&next, &mut epoch)?;
        Ok(next)
    }

    pub(in super::super) fn bind_registry(
        &mut self,
        registry: &SubjectRegistry,
        expected: Option<ReadStamp>,
    ) -> Result<()> {
        let mut epoch = self.authority_writer()?;
        let root = match self.raw_root(&registry.memory_space_id)? {
            Some(root)
                if &root.registry == registry
                    && expected
                        .as_ref()
                        .is_none_or(|stamp| *stamp == root.read_stamp()) =>
            {
                root
            }
            None if expected.is_none() => {
                self.initialize_locked(registry.clone(), false, &mut epoch)?
            }
            _ => return Err(stale()),
        };
        let binding = Binding {
            stamp: root.read_stamp(),
            checked: AtomicUsize::new(*epoch),
        };
        drop(epoch);
        self.binding = Some(Arc::new(binding));
        Ok(())
    }

    pub(super) fn check_namespace(records: &[CompactMutation]) -> Result<()> {
        if records.iter().any(|r| match r {
            CompactMutation::PutJson { namespace, .. }
            | CompactMutation::DeleteJson { namespace, .. } => namespace == NS,
        }) {
            return Err(denied());
        }
        Ok(())
    }
}

use crate::store::sharing::{
    recall::{self, Index},
    Journal, Source, MAX_BYTES,
};
use bm_core::memory::TranscriptTurnRecord;

impl CompactEspStore {
    fn share_source_locked(&self, i: &Source) -> Result<Box<TranscriptTurnRecord>> {
        super::super::transcript_head::share_source_locked(i, |ns, k| {
            self.raw_locked(ns, k, usize::MAX)
        })
    }
    pub(crate) fn share_source(&self, i: &Source) -> Result<Box<TranscriptTurnRecord>> {
        let _guard = self.authority_writer()?;
        self.share_source_locked(i)
    }
    fn share_journal_locked(&self, key: &str) -> Result<Option<Journal>> {
        self.raw_locked(NS, key, MAX_BYTES)?
            .map(|bytes| {
                let j: Journal =
                    bm_core::compact_runtime::json::from_slice(&bytes).map_err(|_| denied())?;
                j.validate(key)?;
                Ok(j)
            })
            .transpose()
    }
    pub(crate) fn share_journal(&self, key: &str) -> Result<Option<Journal>> {
        let _guard = self.authority_guard()?;
        self.share_journal_locked(key)
    }

    fn fact_index_locked(&self, key: &str) -> Result<Option<Index>> {
        self.raw_locked(NS, key, MAX_BYTES)?
            .map(|bytes| {
                let index: Index =
                    bm_core::compact_runtime::json::from_slice(&bytes).map_err(|_| denied())?;
                index.validate(key)?;
                Ok(index)
            })
            .transpose()
    }
    pub(crate) fn fact_index(&self, key: &str) -> Result<Option<Index>> {
        let _guard = self.authority_guard()?;
        self.fact_index_locked(key)
    }
    pub(crate) fn verify_share_read(
        &self,
        root: &SubjectAuthorityRoot,
        key: &str,
        j: &Journal,
        turns: &[Box<TranscriptTurnRecord>],
    ) -> Result<()> {
        self.verify_share_batch(root, [(key, j, turns)])
    }
    pub(crate) fn verify_share_batch<'a>(
        &self,
        root: &SubjectAuthorityRoot,
        reads: impl IntoIterator<Item = recall::Read<'a>>,
    ) -> Result<()> {
        let _guard = self.authority_writer()?;
        if self.raw_root(&root.registry.memory_space_id)?.as_ref() != Some(root) {
            return Err(stale());
        }
        for (key, j, turns) in reads {
            self.check_share_locked(key, Some(j), j, turns)?;
        }
        Ok(())
    }
    fn check_share_locked(
        &self,
        key: &str,
        previous: Option<&Journal>,
        j: &Journal,
        turns: &[Box<TranscriptTurnRecord>],
    ) -> Result<()> {
        if self.share_journal_locked(key)?.as_ref().map(|j| &j.seal) != previous.map(|j| &j.seal)
            || j.intent.sources.len() != turns.len()
        {
            return Err(stale());
        }
        for (input, t) in j.intent.sources.iter().zip(turns) {
            if self.share_source_locked(input)? != *t {
                return Err(stale());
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
        next.validate(key)?;
        let put = Self::put_json_serialized(NS, key, next)?;
        if matches!(&put, CompactMutation::PutJson{raw_json,..} if raw_json.len()>next.max_bytes())
        {
            return Err(denied());
        }
        let _guard = self.authority_writer()?;
        if self.raw_root(&root.registry.memory_space_id)?.as_ref() != Some(root) {
            return Err(stale());
        }
        self.check_share_locked(key, previous, next, turns)?;
        let mut mutations = vec![put];
        recall::update_index(
            previous,
            next,
            now,
            |k| self.fact_index_locked(k),
            |k| {
                recall::withdrawn(self.share_journal_locked(k)?, |s| {
                    self.share_source_locked(s)
                })
            },
            |k, _, index| {
                mutations.push(Self::put_json_serialized(NS, &k, &index)?);
                Ok(())
            },
        )?;
        self.apply_locked(mutations, vec![next.event(now)], WritePurpose::Ordinary)
    }
}

impl recall::Reader for &CompactEspStore {
    fn index(&mut self, key: &str) -> Result<Option<Index>> {
        self.fact_index(key)
    }
    fn journal(&mut self, key: &str) -> Result<Option<Journal>> {
        self.share_journal(key)
    }
    fn turn(&mut self, s: &Source) -> Result<Option<Box<TranscriptTurnRecord>>> {
        self.share_source(s).map(Some)
    }
}
