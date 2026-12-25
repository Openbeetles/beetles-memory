use bm_core::resource::{
    RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
};
use bm_sdk::{EmbeddedFileWriteCost, EmbeddedStorageIo, Error, PressureLevel, Result};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Mutex,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    TornSeal,
    Sealed,
    SwitchedRoot,
    PartialPage,
}
#[derive(Default)]
pub struct Flash {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    pub writes: AtomicUsize,
    pub wal_seals: AtomicUsize,
    pub reads: AtomicUsize,
    pub reads_bytes: AtomicUsize,
    pub enumerations: AtomicUsize,
    pub bound_unknown: AtomicBool,
    pub volume_used: AtomicU64,
    host_reserved: AtomicU64,
    cut: Mutex<Option<Cut>>,
}
impl Flash {
    pub fn arm(&self, cut: Cut) {
        *self.cut.lock().unwrap() = Some(cut);
    }
    fn take_cut(&self, desired: Cut) -> bool {
        let mut pending = self.cut.lock().unwrap();
        if *pending == Some(desired) {
            *pending = None;
            true
        } else {
            false
        }
    }
    pub fn remaining(&self) -> u64 {
        (12 * 1024 * 1024u64)
            .saturating_sub(self.host_reserved.load(SeqCst))
            .saturating_sub(self.volume_used.load(SeqCst))
    }
    pub fn reserve_for_host(&self, leave: u64) {
        self.host_reserved.store(
            (12 * 1024 * 1024u64) - self.volume_used.load(SeqCst) - leave,
            SeqCst,
        );
    }
    pub fn contains(&self, text: &str) -> bool {
        self.files
            .lock()
            .unwrap()
            .values()
            .any(|v| v.windows(text.len()).any(|chunk| chunk == text.as_bytes()))
    }
    fn physical(n: usize) -> u64 {
        128 + (n as u64).div_ceil(128) * 128
    }
    fn put(&self, key: &str, data: Vec<u8>) {
        let mut f = self.files.lock().unwrap();
        let before = f.get(key).map_or(0, |v| Self::physical(v.len()));
        let after = Self::physical(data.len());
        f.insert(key.into(), data);
        self.volume_used.fetch_add(after, SeqCst);
        self.volume_used.fetch_sub(before, SeqCst);
    }
    pub fn corrupt_seal(&self) {
        let mut f = self.files.lock().unwrap();
        let b = f.get_mut("ep.wal").unwrap();
        let n = b.len();
        b[n / 2] ^= 0x20;
    }
    pub fn corrupt_content(&self, needle: &str) {
        let mut f = self.files.lock().unwrap();
        let (_, b) = f
            .iter_mut()
            .find(|(k, b)| {
                k.starts_with("p") && b.windows(needle.len()).any(|w| w == needle.as_bytes())
            })
            .unwrap();
        b[0] ^= 0x40;
    }
    pub fn old_files(&self) -> Vec<(String, Vec<u8>)> {
        self.files
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}
impl EmbeddedStorageIo for Flash {
    fn file_write_cost(&self, len: usize) -> Result<Option<EmbeddedFileWriteCost>> {
        if self.bound_unknown.load(SeqCst) {
            return Ok(None);
        }
        // The fixed-size allocator accounts for actual directory entries and
        // 128-byte sectors. Four MiB of this volume belong to the host.
        Ok(Some(EmbeddedFileWriteCost {
            available_bytes: self.remaining(),
            max_additional_bytes: Self::physical(len),
        }))
    }

    fn ensure_dir(&self, _: &str) -> Result<()> {
        self.writes.fetch_add(1, SeqCst);
        Ok(())
    }
    fn file_exists(&self, key: &str) -> Result<bool> {
        Ok(self.files.lock().unwrap().contains_key(key))
    }
    fn read_file_optional(&self, key: &str, max: usize) -> Result<Option<Vec<u8>>> {
        self.reads.fetch_add(1, SeqCst);
        let f = self.files.lock().unwrap();
        if let Some(data) = f.get(key) {
            self.reads_bytes.fetch_add(data.len(), SeqCst);
        }
        match f.get(key) {
            Some(v) if v.len() > max => Err(Error::config("test_flash", "file exceeds bound")),
            v => Ok(v.cloned()),
        }
    }
    fn write_file_durable(&self, key: &str, b: &[u8], _: bool) -> Result<()> {
        let _medium = super::allocation::ExternalMedium::enter();
        self.writes.fetch_add(1, SeqCst);
        if key.starts_with("p") && self.take_cut(Cut::PartialPage) {
            self.put(key, b[..b.len() / 2].to_vec());
            return Err(Error::config_code("test_power_cut", "partial_cow_page"));
        }
        self.put(key, b.to_vec());
        Ok(())
    }
    fn write_file_atomic(&self, _: &str, key: &str, b: &[u8], sync: bool) -> Result<()> {
        self.write_file_durable(key, b, sync)?;
        if key == "ep.root" && self.take_cut(Cut::SwitchedRoot) {
            return Err(Error::config_code("test_power_cut", "root_switched"));
        }
        Ok(())
    }
    fn append_file_durable(&self, key: &str, b: &[u8], _: bool) -> Result<()> {
        let _medium = super::allocation::ExternalMedium::enter();
        self.writes.fetch_add(1, SeqCst);
        if key == "ep.wal" {
            self.wal_seals.fetch_add(1, SeqCst);
        }
        let torn = self.take_cut(Cut::TornSeal);
        let mut bytes = self
            .files
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .unwrap_or_default();
        bytes.extend_from_slice(if torn { &b[..b.len() / 2] } else { b });
        self.put(key, bytes);
        if torn || self.take_cut(Cut::Sealed) {
            return Err(Error::config_code(
                "test_power_cut",
                "seal_write_interrupted",
            ));
        }
        Ok(())
    }
    fn remove_file_if_present(&self, key: &str) -> Result<()> {
        let _medium = super::allocation::ExternalMedium::enter();
        self.writes.fetch_add(1, SeqCst);
        if let Some(old) = self.files.lock().unwrap().remove(key) {
            self.volume_used
                .fetch_sub(Self::physical(old.len()), SeqCst);
        }
        Ok(())
    }
    fn list_files_optional(&self, dir: &str) -> Result<Vec<String>> {
        self.enumerations.fetch_add(1, SeqCst);
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        Ok(self
            .files
            .lock()
            .unwrap()
            .keys()
            .filter_map(|p| p.strip_prefix(&prefix).map(str::to_owned))
            .collect())
    }
}
pub struct Firmware {
    pub ttl: AtomicU64,
    pub calls: AtomicUsize,
    pub available: AtomicU64,
    pub heap: AtomicU64,
    pub largest: AtomicU64,
    pub psram: AtomicU64,
}
impl Default for Firmware {
    fn default() -> Self {
        Self {
            available: AtomicU64::new(12 * 1024 * 1024),
            ttl: AtomicU64::new(120_000),
            calls: AtomicUsize::new(0),
            heap: AtomicU64::new(224 * 1024),
            largest: AtomicU64::new(128 * 1024),
            psram: AtomicU64::new(0),
        }
    }
}
impl RuntimeResourceProbe for Firmware {
    fn probe(&self, now: u64) -> Result<RuntimeResourceObservation> {
        let mut obs = RuntimeResourceObservation::unavailable(
            now,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        obs.unavailable_reason = None;
        obs.pressure = PressureLevel::Normal;
        self.calls.fetch_add(1, SeqCst);
        obs.ttl_ms = self.ttl.load(SeqCst);
        obs.internal_heap_free_bytes = Some(self.heap.load(SeqCst));
        obs.internal_heap_minimum_free_bytes = Some(self.heap.load(SeqCst).min(160 * 1024));
        obs.internal_heap_largest_block_bytes = Some(self.largest.load(SeqCst));
        let psram = self.psram.load(SeqCst);
        if psram > 0 {
            obs.psram_total_bytes = Some(psram);
            obs.psram_free_bytes = Some(psram);
            obs.psram_largest_block_bytes = Some(psram / 2);
        }
        obs.storage_total_bytes = Some(16 * 1024 * 1024);
        obs.storage_available_bytes = Some(self.available.load(SeqCst));
        Ok(obs)
    }
}
