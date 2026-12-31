use super::super::store::CompactMutation;
use super::codec::{capacity, corrupt, MAX_WAL, PAGE};
use super::{Pages, Transaction, WritePurpose};
use crate::runtime::metric_events::{materialize_metric_event_source, StoreMetricEventSourceRead};
use crate::storage::config::{enforce_event_key_budget, enforce_logical_key_budget};
use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind};
use crate::StoreCapacityBudget;
use bm_core::{budget::RuntimeBudgetReport, Error, Result};
use sha2::{Digest, Sha256};

fn address(ns: &str, key: &str) -> Result<Vec<u8>> {
    let len = u16::try_from(ns.len()).map_err(|_| capacity("namespace_exceeds_page"))?;
    let mut bytes = Vec::with_capacity(3 + ns.len() + key.len());
    bytes.push(b'k');
    bytes.extend_from_slice(&len.to_be_bytes());
    bytes.extend_from_slice(ns.as_bytes());
    bytes.extend_from_slice(key.as_bytes());
    Ok(bytes)
}

fn event_key(sequence: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(9);
    bytes.push(b'e');
    bytes.extend_from_slice(&sequence.to_be_bytes());
    bytes
}

fn event_id_key(event_id: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(1 + event_id.len());
    bytes.push(b'i');
    bytes.extend_from_slice(event_id.as_bytes());
    bytes
}

fn decode_event(bytes: &[u8]) -> Result<MemoryStoreEvent> {
    bm_core::compact_runtime::json::from_slice(bytes).map_err(|_| corrupt("invalid_stored_event"))
}

// Retention only needs indexed identity. Decode these fields without
// materializing the arbitrary event payload, already sealed at commit.
#[derive(serde::Deserialize)]
struct EventIdentity {
    event_id: String,
    kind: MemoryStoreEventKind,
}
fn event_identity(bytes: &[u8]) -> Result<EventIdentity> {
    bm_core::compact_runtime::json::from_slice(bytes).map_err(|_| corrupt("invalid_event_identity"))
}

impl Transaction<'_> {
    fn append_event(&mut self, event: &MemoryStoreEvent, encoded: &[u8], max: usize) -> Result<()> {
        let id = event_id_key(&event.event_id);
        if let Some(seq) = self.pages.get(self.root, &id, 8)? {
            let seq = u64::from_be_bytes(
                seq.as_slice()
                    .try_into()
                    .map_err(|_| corrupt("bad_event_sequence"))?,
            );
            let prior = self
                .pages
                .get(self.root, &event_key(seq), max)?
                .ok_or_else(|| corrupt("event_identity_unresolved"))?;
            if prior != encoded {
                return Err(corrupt("event_identity_conflict"));
            }
            return Ok(());
        }
        let seq = self.root.event_next;
        self.root.event_next = seq
            .checked_add(1)
            .ok_or_else(|| capacity("event_sequence_exhausted"))?;
        self.set(event_key(seq), Some(encoded))?;
        self.set(id, Some(&seq.to_be_bytes()))
    }

    fn drop_event(&mut self, seq: u64, max: usize) -> Result<()> {
        let key = event_key(seq);
        let Some(bytes) = self.pages.get(self.root, &key, max)? else {
            return Ok(());
        };
        let event = event_identity(&bytes)?;
        self.set(key, None)?;
        self.set(event_id_key(&event.event_id), None)
    }
}

impl Pages {
    pub(in super::super) fn store_incarnation(&self) -> Result<u64> {
        self.with_root(|root| {
            let bytes = Sha256::digest(root.incarnation);
            Ok(u64::from_be_bytes(bytes[..8].try_into().expect("digest prefix")).max(1))
        })
    }

    pub(in super::super) fn registry_presence(&self, ns: &str) -> Result<(bool, bool)> {
        self.with_root(|root| {
            let mut any = false;
            self.scan(root, b"k", None, |_, _| {
                any = true;
                Ok(false)
            })?;
            let mut has_registry = false;
            self.scan(root, &address(ns, "")?, None, |_, _| {
                has_registry = true;
                Ok(false)
            })?;
            Ok((any, has_registry))
        })
    }

    pub(in super::super) fn raw(
        &self,
        ns: &str,
        key: &str,
        max: usize,
    ) -> Result<Option<Box<[u8]>>> {
        self.with_root(|root| {
            Ok(self
                .get(root, &address(ns, key)?, max)?
                .map(Vec::into_boxed_slice))
        })
    }

    pub(in super::super) fn list(
        &self,
        ns: &str,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
        byte_limit: usize,
    ) -> Result<Vec<(String, Box<[u8]>)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let base = address(ns, prefix)?;
        let cut = base.len() - prefix.len();
        let after = after.map(|key| address(ns, key)).transpose()?;
        self.with_root(|root| {
            let mut out = Vec::new();
            let mut left = byte_limit;
            self.scan(root, &base, after.as_deref(), |key, page| {
                let k = std::str::from_utf8(&key[cut..])
                    .map_err(|_| corrupt("logical_key_not_utf8"))?;
                left = left
                    .checked_sub(k.len() + std::mem::size_of::<(String, Box<[u8]>)>())
                    .ok_or_else(|| capacity("page_results_exceed_working_set"))?;
                let bytes = self.value(page, left)?;
                left -= bytes.len();
                out.push((k.to_owned(), bytes.into_boxed_slice()));
                Ok(out.len() < limit)
            })?;
            Ok(out)
        })
    }

    pub(in super::super) fn count(&self, ns: &str, prefix: &str) -> Result<usize> {
        self.with_root(|root| {
            let mut count = 0usize;
            self.scan(root, &address(ns, prefix)?, None, |_, _| {
                count = count
                    .checked_add(1)
                    .ok_or_else(|| corrupt("count_overflow"))?;
                Ok(true)
            })?;
            Ok(count)
        })
    }

    #[inline(never)]
    pub(in super::super) fn keys(
        &self,
        ns: &str,
        prefix: &str,
        byte_limit: usize,
    ) -> Result<Vec<String>> {
        let base = address(ns, prefix)?;
        let cut = base.len() - prefix.len();
        self.with_root(|root| {
            let mut out = Vec::new();
            let mut left = byte_limit;
            self.scan(root, &base, None, |key, _| {
                let k = std::str::from_utf8(&key[cut..])
                    .map_err(|_| corrupt("logical_key_not_utf8"))?;
                left = left
                    .checked_sub(k.len() + std::mem::size_of::<String>())
                    .ok_or_else(|| capacity("page_results_exceed_working_set"))?;
                out.push(k.to_owned());
                Ok(true)
            })?;
            Ok(out)
        })
    }

    pub(in super::super) fn state_digest(&self) -> Result<String> {
        self.with_root(|root| Ok(format!("{:x}", Sha256::digest(root.encode()))))
    }

    pub(in super::super) fn events(
        &self,
        cap: StoreCapacityBudget,
    ) -> Result<StoreMetricEventSourceRead> {
        self.with_root(|root| {
            let mut events = Vec::new();
            let mut left = cap.snapshot_max_bytes;
            self.scan(root, b"e", None, |_, ptr| {
                if events.len() >= cap.event_log_max_items {
                    return Err(Error::config_code(
                        "runtime_metrics_event_capacity",
                        "metric_event_source_exceeds_item_budget",
                    ));
                }
                let bytes = self.value(ptr, left)?;
                left -= bytes.len();
                events.push(decode_event(&bytes)?);
                Ok(true)
            })?;
            materialize_metric_event_source(&events, cap)
        })
    }

    pub(in super::super) fn commit(
        &self,
        report: &RuntimeBudgetReport,
        cap: StoreCapacityBudget,
        records: &[CompactMutation],
        events: &[MemoryStoreEvent],
        purpose: WritePurpose,
    ) -> Result<()> {
        if records.len() > report.store_working_set.max_transaction_addresses
            || events.len() > report.store_working_set.max_transaction_events
        {
            return Err(capacity("transaction_item_working_set_exceeded"));
        }
        let mut staging = records
            .len()
            .saturating_mul(std::mem::size_of::<CompactMutation>());
        let mut largest = MAX_WAL;
        for record in records {
            let (ns, key, bytes) = match record {
                CompactMutation::PutJson {
                    namespace,
                    key,
                    raw_json,
                } => (namespace, key, raw_json.len()),
                CompactMutation::DeleteJson { namespace, key } => (namespace, key, 0),
            };
            enforce_logical_key_budget(cap, ns, key, "memory_write_transaction")?;
            if bytes > cap.snapshot_max_bytes {
                return Err(capacity("record_exceeds_working_set"));
            }
            staging = staging
                .saturating_add(ns.len() + key.len())
                .saturating_add(bytes);
            largest = largest.max(bytes);
        }
        let mut encoded = Vec::with_capacity(events.len());
        for event in events {
            enforce_event_key_budget(cap, event, "memory_write_transaction")?;
            let bytes = bm_core::compact_runtime::json::to_vec(event)
                .map_err(|_| corrupt("invalid_event_record"))?;
            largest = largest.max(bytes.len());
            staging = staging.saturating_add(
                bytes.len().saturating_mul(2) + std::mem::size_of::<MemoryStoreEvent>(),
            );
            encoded.push(bytes);
        }
        self.transaction(report, staging as u64, largest as u64, purpose, |txn| {
            for rec in records {
                match rec {
                    CompactMutation::PutJson {
                        namespace,
                        key,
                        raw_json,
                    } => txn.set(address(namespace, key)?, Some(raw_json))?,
                    CompactMutation::DeleteJson { namespace, key } => {
                        txn.set(address(namespace, key)?, None)?
                    }
                }
            }
            for (event, bytes) in events.iter().zip(&encoded) {
                txn.append_event(event, bytes, cap.snapshot_max_bytes)?;
            }
            while txn.root.event_next - txn.root.event_first
                > cap.event_log_max_items.max(16) as u64
            {
                txn.drop_event(txn.root.event_first, cap.snapshot_max_bytes)?;
                txn.root.event_first += 1;
            }
            Ok(())
        })
    }

    pub(in super::super) fn trim(
        &self,
        report: &RuntimeBudgetReport,
        keep: usize,
        max_record: usize,
    ) -> Result<usize> {
        self.transaction(
            report,
            PAGE as u64,
            MAX_WAL as u64,
            WritePurpose::Reclamation,
            |txn| {
                let mut eligible = Vec::new();
                let mut count = 0usize;
                self.scan(txn.root, b"e", None, |k, p| {
                    count += 1;
                    if eligible.len() < report.store_working_set.max_transaction_events
                        && event_identity(&self.value(p, max_record)?)?.kind
                            == MemoryStoreEventKind::RuntimeLifecycle
                    {
                        eligible.push(u64::from_be_bytes(
                            k[1..]
                                .try_into()
                                .map_err(|_| corrupt("invalid_event_key"))?,
                        ));
                    }
                    Ok(true)
                })?;
                eligible.truncate(count.saturating_sub(keep));
                for &seq in &eligible {
                    txn.drop_event(seq, max_record)?;
                }
                Ok(eligible.len())
            },
        )
    }
}
