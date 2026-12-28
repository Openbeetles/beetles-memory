//! Immutable Flash pages, one bounded commit seal, and a checkpoint root.
//! Reads resolve the durable seal without creating files or cleaning debris.

mod codec;
mod records;
mod tree;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use bm_core::budget::{RuntimeBudgetAuthority, RuntimeBudgetReport};
use bm_core::Result;

use crate::storage::embedded::storage_io::EmbeddedStorageIo;
use crate::{StoreBackendConfig, StoreMountMode, StoreRepairReport};
use codec::*;

const ROOT: &str = "ep.root";
const STAGE: &str = "ep.tmp";
const WAL: &str = "ep.wal";
// Bound the decoded node and key allocations, raw input/output pages, the
// checked commit frame and the path of page references. Record input and
// staged events are accounted separately.
const TREE_HEAP: u64 = 12 * PAGE as u64 + 3 * MAX_WAL as u64;

fn file_name(id: u32) -> String {
    format!("p{id:08x}.b")
}

pub(super) struct Pages {
    io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
    authority: Arc<RuntimeBudgetAuthority>,
    gate: Arc<Mutex<PageGate>>,
    resident: OnceLock<Arc<Mutex<Option<Root>>>>,
    binding: [u8; 32],
    fsync: bool,
}

#[derive(Default)]
pub(super) struct PageGate {
    mounted: BTreeMap<[u8; 16], Weak<Mutex<Option<Root>>>>,
}

/// The caller retains room for one raw node, its decoded keys and entries,
/// lookup/fragment scratch and the firmware reserve. The remaining heap is
/// divided between the encoded record, its decoded form and returned rows.
pub(super) struct ReadLimits {
    pub file: usize,
    pub output: usize,
}
impl ReadLimits {
    pub fn from_report(report: &RuntimeBudgetReport) -> Result<Self> {
        Self::with_scratch(report, 0, 0)
    }

    pub(super) fn with_scratch(
        report: &RuntimeBudgetReport,
        held: usize,
        largest: usize,
    ) -> Result<Self> {
        let snapshot = &report.resource_snapshot;
        let heap = snapshot
            .internal_heap_free_bytes
            .ok_or_else(|| capacity("read_heap_unavailable"))?;
        let block = snapshot
            .internal_heap_largest_block_bytes
            .ok_or_else(|| capacity("read_contiguous_block_unavailable"))?;
        if snapshot.stale || block > heap || block < PAGE as u64 || block < largest as u64 {
            return Err(capacity("insufficient_read_contiguous_block"));
        }
        let working = heap
            .min(report.store_working_set.max_staging_bytes)
            .saturating_sub(held as u64);
        let output = (working.saturating_sub(6 * PAGE as u64) / 3).min(block);
        if output < PAGE as u64 {
            return Err(capacity("insufficient_page_read_heap"));
        }
        Ok(Self {
            file: block.min(MAX_WAL as u64) as usize,
            output: usize::try_from(output).unwrap_or(usize::MAX),
        })
    }
}

enum Seal {
    Clean,
    Partial,
    Committed(Box<Wal>),
}

impl Seal {
    fn visible(&self, checkpoint: Root) -> Result<Root> {
        match self {
            Self::Committed(wal) if checkpoint == wal.before || checkpoint == wal.after => {
                Ok(wal.after)
            }
            Self::Committed(_) => Err(corrupt("journal_or_root_identity_mismatch")),
            Self::Clean | Self::Partial => Ok(checkpoint),
        }
    }
}

/// Only explicit withdrawal/retention may use the upper half of the
/// normal Flash reserve. Keep the lower half for bounded recovery.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WritePurpose {
    Ordinary,
    Reclamation,
}

struct Window {
    remaining: u64,
    reserve: u64,
}

impl Window {
    fn from_report(
        report: &RuntimeBudgetReport,
        staging: u64,
        largest: u64,
        purpose: WritePurpose,
    ) -> Result<Self> {
        let headroom = report
            .embedded_write_headroom
            .ok_or_else(|| capacity("firmware_flash_or_heap_unavailable"))?;
        if staging > report.store_working_set.max_staging_bytes
            || !headroom.admits(0, staging, largest)
        {
            return Err(capacity("insufficient_flash_heap_or_contiguous_block"));
        }
        let available = report
            .resource_snapshot
            .storage_available_bytes
            .ok_or_else(|| capacity("firmware_flash_unavailable"))?;
        let total = report
            .resource_snapshot
            .storage_total_bytes
            .ok_or_else(|| capacity("firmware_flash_unavailable"))?;
        let reserve = bm_core::budget::EmbeddedWriteHeadroom::flash_reserve(total);
        let reserve = if purpose == WritePurpose::Reclamation {
            reserve.div_ceil(2)
        } else {
            reserve
        };
        let remaining = available.saturating_sub(reserve);
        if remaining == 0 {
            return Err(capacity("insufficient_flash_growth"));
        }
        Ok(Self { remaining, reserve })
    }

    fn charge(&mut self, pages: &Pages, size: usize, held: u64) -> Result<u64> {
        let facts = pages
            .io
            .file_write_cost(size)?
            .ok_or_else(|| capacity("flash_allocation_bound_unavailable"))?;
        let available = self
            .remaining
            .min(facts.available_bytes.saturating_sub(self.reserve));
        let charge = facts.max_additional_bytes;
        if charge < size as u64 || charge > available.saturating_sub(held) || held > available {
            return Err(capacity("flash_allocation_would_cross_reserve"));
        }
        self.remaining = available - charge;
        Ok(charge)
    }
}

impl Pages {
    pub(super) fn new(
        config: &StoreBackendConfig,
        io: Arc<dyn EmbeddedStorageIo + Send + Sync>,
        gate: Arc<Mutex<PageGate>>,
        authority: Arc<RuntimeBudgetAuthority>,
    ) -> Self {
        Self {
            io,
            authority,
            gate,
            resident: OnceLock::new(),
            fsync: config.fsync(),
            binding: digest(config.profile().as_str().as_bytes()),
        }
    }

    fn read_page(&self, page: PageRef) -> Result<Vec<u8>> {
        let bytes = self
            .io
            .read_file_optional(&file_name(page.id), PAGE)?
            .ok_or_else(|| corrupt("referenced_page_missing"))?;
        if digest(&bytes) != page.hash {
            return Err(corrupt("referenced_page_digest_mismatch"));
        }
        Ok(bytes)
    }

    fn seal(&self, limit: usize) -> Result<Seal> {
        match self.io.read_file_optional(WAL, limit)? {
            None => Ok(Seal::Clean),
            Some(bytes) => Ok(match Wal::decode(&bytes)? {
                Some(wal) => Seal::Committed(Box::new(wal)),
                None => Seal::Partial,
            }),
        }
    }

    fn checkpoint_root(&self) -> Result<Option<Root>> {
        let Some(bytes) = self.io.read_file_optional(ROOT, ROOT_SIZE)? else {
            return Ok(None);
        };
        let root = Root::decode(&bytes)?;
        if root.binding != self.binding {
            return Err(corrupt("store_profile_mismatch"));
        }
        Ok(Some(root))
    }

    fn checkpoint_required(&self) -> Result<Root> {
        self.checkpoint_root()?
            .ok_or_else(|| corrupt("checkpoint_root_missing"))
    }

    fn attach_root(&self, gate: &mut PageGate, root: Root) -> Result<()> {
        gate.mounted.retain(|_, slot| slot.strong_count() != 0);
        let slot = gate
            .mounted
            .get(&root.incarnation)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let slot = Arc::new(Mutex::new(None));
                gate.mounted.insert(root.incarnation, Arc::downgrade(&slot));
                slot
            });
        *slot.lock().map_err(|_| corrupt("root_cache_poisoned"))? = Some(root);
        self.resident
            .set(slot)
            .map_err(|_| corrupt("root_already_mounted"))
    }
    fn root_slot(&self) -> Result<std::sync::MutexGuard<'_, Option<Root>>> {
        self.resident
            .get()
            .ok_or_else(|| corrupt("root_not_mounted"))?
            .lock()
            .map_err(|_| corrupt("root_cache_poisoned"))
    }
    fn with_root<T>(&self, read: impl FnOnce(Root) -> Result<T>) -> Result<T> {
        let _guard = self
            .gate
            .lock()
            .map_err(|_| corrupt("root_gate_poisoned"))?;
        let root = self
            .root_slot()?
            .ok_or_else(|| corrupt("durable_seal_requires_recovery"))?;
        read(root)
    }

    #[inline(never)]
    pub(super) fn mount(
        &self,
        report: &RuntimeBudgetReport,
    ) -> Result<(StoreMountMode, StoreRepairReport, bool)> {
        let mut gate = self
            .gate
            .lock()
            .map_err(|_| corrupt("root_gate_poisoned"))?;
        let can_write = || -> Result<Window> {
            let mut window =
                Window::from_report(report, TREE_HEAP, MAX_WAL as u64, WritePurpose::Ordinary)?;
            window.charge(self, MAX_WAL, 0)?;
            window.charge(self, ROOT_SIZE, 0)?;
            Ok(window)
        };
        if let Some(root) = self.checkpoint_root()? {
            let limits = ReadLimits::from_report(report)?;
            let seal = self.seal(limits.file)?;
            let visible = seal.visible(root)?;
            if visible.tree.id != 0 {
                Node::decode(&self.read_page(visible.tree)?)?;
            }
            let mode = match can_write() {
                Ok(_) => StoreMountMode::ReadWrite,
                Err(e) if e.stage() == "store_medium_capacity" => StoreMountMode::ReadOnlyCapacity,
                Err(e) => return Err(e),
            };
            let repair = match seal {
                Seal::Clean => StoreRepairReport::clean(),
                Seal::Partial => StoreRepairReport::report_only("uncommitted_partial_page_journal"),
                Seal::Committed(_) => {
                    StoreRepairReport::report_only("committed_page_journal_visible")
                }
            };
            self.attach_root(&mut gate, visible)?;
            return Ok((mode, repair, false));
        }
        for old in ["mf.j", "snap.b", "wal.log"] {
            if self.io.file_exists(old)? {
                // Some hosts automatically erase on the generic rebuild error.
                return Err(corrupt("prior_format_requires_explicit_migration"));
            }
        }
        let mut window = can_write()?;
        window.charge(self, ROOT_SIZE, 0)?;
        // Enumeration is confined to provisioning. A regular cold mount
        // reads a single checkpoint, a bounded seal and the index root.
        let files = self.io.list_files_optional("")?;
        if files.iter().any(|name| name != STAGE) {
            return Err(corrupt("unknown_files_without_root"));
        }
        let mut root = Root {
            binding: self.binding,
            ..Root::default()
        };
        getrandom::fill(&mut root.incarnation)
            .map_err(|_| corrupt("store_incarnation_unavailable"))?;
        self.io.ensure_dir("")?;
        self.io
            .write_file_atomic(STAGE, ROOT, &root.encode(), self.fsync)?;
        self.attach_root(&mut gate, root)?;
        Ok((StoreMountMode::ReadWrite, StoreRepairReport::clean(), true))
    }

    fn checkpoint_locked(&self, root: Root, seal: &Seal, budget: &mut Window) -> Result<bool> {
        let visible = seal.visible(root)?;
        match seal {
            Seal::Clean => return Ok(false),
            Seal::Partial => {}
            Seal::Committed(wal) => {
                if visible != root {
                    budget.charge(self, ROOT_SIZE, 0)?;
                    self.io
                        .write_file_atomic(STAGE, ROOT, &visible.encode(), self.fsync)?;
                }
                // The checkpoint switches first. Interrupted reclamation can
                // repeat safely while the same seal is still present.
                for &id in &wal.retired {
                    self.io.remove_file_if_present(&file_name(id))?;
                }
            }
        }
        self.io.remove_file_if_present(WAL)?;
        Ok(true)
    }

    fn collect_unpublished(&self, start: u32, limit: usize) -> Result<()> {
        // A failed sequence of new, consecutive page IDs may survive reset.
        // Remove from the end so another reset does not leave a hole.
        let mut end = start;
        while self.io.file_exists(&file_name(end))? {
            if (end - start) as usize >= limit {
                return Err(corrupt("unpublished_pages_exceed_transaction_bound"));
            }
            end = end
                .checked_add(1)
                .ok_or_else(|| capacity("page_address_exhausted"))?;
        }
        for id in (start..end).rev() {
            self.io.remove_file_if_present(&file_name(id))?;
        }
        Ok(())
    }

    pub(super) fn checkpoint(
        &self,
        report: &RuntimeBudgetReport,
        purpose: WritePurpose,
    ) -> Result<bool> {
        let _gate = self
            .gate
            .lock()
            .map_err(|_| corrupt("root_gate_poisoned"))?;
        self.authority
            .validate_cached_admission(&report.report_id, super::store::now_unix_secs())?;
        let root = self.checkpoint_required()?;
        let seal = self.seal(ReadLimits::from_report(report)?.file)?;
        let mut window = Window::from_report(report, TREE_HEAP, MAX_WAL as u64, purpose)?;
        window.charge(self, ROOT_SIZE, 0)?;
        let visible = seal.visible(root)?;
        let changed = self.checkpoint_locked(root, &seal, &mut window)?;
        self.collect_unpublished(visible.next, Self::MAX_UNPUBLISHED_PAGES)?;
        *self.root_slot()? = Some(visible);
        Ok(changed)
    }

    const MAX_UNPUBLISHED_PAGES: usize = 2048;

    #[inline(never)]
    fn transaction<T>(
        &self,
        report: &RuntimeBudgetReport,
        staging: u64,
        largest: u64,
        purpose: WritePurpose,
        update: impl FnOnce(&mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let _gate = self
            .gate
            .lock()
            .map_err(|_| corrupt("root_gate_poisoned"))?;
        self.authority
            .validate_cached_admission(&report.report_id, super::store::now_unix_secs())?;
        let root = self.checkpoint_required()?;
        let seal = self.seal(ReadLimits::from_report(report)?.file)?;
        let before = seal.visible(root)?;
        let mut window = Window::from_report(
            report,
            TREE_HEAP.saturating_add(staging),
            largest.max(MAX_WAL as u64),
            purpose,
        )?;
        // Reserve both the commit seal and the *next* checkpoint before any
        // COW page is created. Existing pages remain allocated until then.
        let mut estimate = Window {
            remaining: window.remaining,
            reserve: window.reserve,
        };
        let held = estimate
            .charge(self, MAX_WAL, 0)?
            .checked_add(estimate.charge(self, ROOT_SIZE, 0)?)
            .ok_or_else(|| capacity("commit_reserve_overflow"))?;
        self.checkpoint_locked(root, &seal, &mut window)?;
        let limit = Self::MAX_UNPUBLISHED_PAGES;
        self.collect_unpublished(before.next, limit)?;
        let mut txn = Transaction {
            pages: self,
            root: before,
            first: before.next,
            retired: Vec::new(),
            window,
            held,
            limit,
        };
        let value = match update(&mut txn) {
            Ok(value) => value,
            Err(e) => {
                self.collect_unpublished(before.next, limit)?;
                return Err(e);
            }
        };
        if txn.root == before {
            return Ok(value);
        }
        txn.root.generation = before
            .generation
            .checked_add(1)
            .ok_or_else(|| capacity("page_generation_exhausted"))?;
        if let Err(error) = self
            .authority
            .validate_cached_admission(&report.report_id, super::store::now_unix_secs())
        {
            self.collect_unpublished(before.next, limit)?;
            return Err(error);
        }
        let wal = Wal {
            before,
            after: txn.root,
            retired: txn.retired,
        }
        .encode()?;
        // Once append starts a returned I/O error may still mean the complete
        // seal reached flash. The next reader decides from the checked frame.
        if let Err(write_error) = self.io.append_file_durable(WAL, &wal, self.fsync) {
            let mut slot = self.root_slot()?;
            *slot = None;
            *slot = Some(self.seal(MAX_WAL)?.visible(before)?);
            return Err(write_error);
        }
        *self.root_slot()? = Some(txn.root);
        Ok(value)
    }
}

struct Transaction<'a> {
    pages: &'a Pages,
    root: Root,
    first: u32,
    retired: Vec<u32>,
    window: Window,
    held: u64,
    limit: usize,
}

impl Transaction<'_> {
    fn write_page(&mut self, bytes: &[u8]) -> Result<PageRef> {
        if bytes.len() > PAGE || (self.root.next - self.first) as usize >= self.limit {
            return Err(capacity("transaction_page_limit"));
        }
        self.window.charge(self.pages, bytes.len(), self.held)?;
        let id = self.root.next;
        self.root.next = id
            .checked_add(1)
            .ok_or_else(|| capacity("page_address_exhausted"))?;
        self.pages
            .io
            .write_file_durable(&file_name(id), bytes, self.pages.fsync)?;
        self.root.live_bytes = self
            .root
            .live_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| capacity("page_byte_counter_overflow"))?;
        Ok(PageRef {
            id,
            hash: digest(bytes),
        })
    }
    fn retire(&mut self, page: PageRef, bytes: usize) -> Result<()> {
        if page.id == 0 {
            return Ok(());
        }
        if self.retired.len() >= (MAX_WAL - 2 * ROOT_SIZE - 52) / 4 {
            return Err(capacity("transaction_journal_too_large"));
        }
        self.root.live_bytes = self
            .root
            .live_bytes
            .checked_sub(bytes as u64)
            .ok_or_else(|| corrupt("invalid_page_byte_counter"))?;
        self.retired.push(page.id);
        Ok(())
    }
}
