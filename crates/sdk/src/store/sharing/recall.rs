//! The recipient index is a locator, never an authorization cache.
use super::*;
use crate::{store_internal::StorePlatform, MemoryRecallRequest, MemoryRecallTemporalOperation};
use std::collections::BTreeMap;

pub(crate) const INDEX_PREFIX: &str = "fact-reader:";
const MAX_PER_READER: usize = 32;
const MAX_DELIVERY: usize = 4;

/// A current, local-only disclosure. Contains neither a transcript locator nor a controller.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedFactHit {
    pub version: String,
    pub text: String,
}
impl std::fmt::Debug for SharedFactHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedFactHit")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Index {
    entries: BTreeMap<String, u64>,
    seal: String,
}
fn address(stamp: &ReadStamp, r: &ShareRecipient) -> Result<String> {
    Ok(format!("{INDEX_PREFIX}{}", digest(&(stamp, r))?))
}
impl Index {
    pub(crate) fn validate(&self, key: &str) -> Result<()> {
        check(self.entries.len() <= MAX_PER_READER && self.seal == digest(&(key, &self.entries))?)?;
        for (id, expires) in &self.entries {
            share_key(id)?;
            check(*expires > 0)?;
        }
        Ok(())
    }
}

// Only irreversible transcript withdrawals release a slot. Read failures,
// temporary policy denials and model errors never evict a live publication.
pub(crate) fn withdrawn(
    journal: Option<Journal>,
    mut source: impl FnMut(&Source) -> Result<Box<TranscriptTurnRecord>>,
) -> Result<bool> {
    for s in &journal.ok_or_else(denied)?.intent.sources {
        let turn = source(s)?;
        // Archive may replace the lifecycle label but cannot undo redaction.
        if matches!(
            turn.redaction_state,
            TranscriptRedactionState::Masked | TranscriptRedactionState::RawDeleted
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn update_index(
    previous: Option<&Journal>,
    next: &Journal,
    now: u64,
    mut load: impl FnMut(&str) -> Result<Option<Index>>,
    mut released: impl FnMut(&str) -> Result<bool>,
    mut write: impl FnMut(String, Option<Index>, Index) -> Result<()>,
) -> Result<()> {
    let empty = BTreeSet::new();
    let before = previous
        .and_then(Journal::recall_recipients)
        .unwrap_or(&empty);
    let after = next.recall_recipients().unwrap_or(&empty);
    for r in before.symmetric_difference(after) {
        let key = address(&next.intent.stamp, r)?;
        let old = load(&key)?;
        let mut entries = old.as_ref().map(|x| x.entries.clone()).unwrap_or_default();
        entries.retain(|_, e| *e > now);
        let id = next.intent.id()?;
        if after.contains(r) {
            if entries.len() == MAX_PER_READER {
                let mut victim = None;
                for old_id in entries.keys() {
                    if released(&share_key(old_id)?)? {
                        victim = Some(old_id.clone());
                        break;
                    }
                }
                if let Some(victim) = victim {
                    entries.remove(&victim);
                }
            }
            entries.insert(id, next.intent.expires);
            check(entries.len() <= MAX_PER_READER)?;
        } else {
            entries.remove(&id);
        }
        let seal = digest(&(&key, &entries))?;
        write(key, old, Index { entries, seal })?;
    }
    Ok(())
}

pub(crate) type Read<'a> = (&'a str, &'a Journal, &'a [Box<TranscriptTurnRecord>]);

/// Run only at the SDK query boundary. Internal model, eval and historical
/// projections must never silently acquire the local disclosure purpose.
pub(crate) trait Reader {
    fn index(&mut self, key: &str) -> Result<Option<Index>>;
    fn journal(&mut self, key: &str) -> Result<Option<Journal>>;
    fn turn(&mut self, source: &Source) -> Result<Option<Box<TranscriptTurnRecord>>>;
}

pub(crate) struct Selection {
    selected: Vec<(String, Box<Journal>, Vec<Box<TranscriptTurnRecord>>)>,
    now: u64,
    expiry: u64,
}

#[inline(never)]
pub(crate) fn select(
    store: &mut impl Reader,
    runtime: &MemoryRuntime,
    root: &SubjectAuthorityRoot,
    request: &MemoryRecallRequest,
    now: u64,
) -> Result<Option<Selection>> {
    let limit = request.limit;
    if limit == 0
        || request.query.trim().is_empty()
        || !matches!(
            request.temporal_operation,
            MemoryRecallTemporalOperation::Current
        )
    {
        return Ok(None);
    }
    let Ok(reader) = ShareRecipient::from_mounted(runtime, root) else {
        return Ok(None);
    };
    let stamp = root.read_stamp();
    let ranked = rank_share_candidates(store, &reader, &stamp, &request.query, now)?;
    if ranked.is_empty() {
        return Ok(None);
    }
    resolve_ranked_shares(store, ranked, limit, now, &reader)
}

#[inline(never)]
fn rank_share_candidates(
    store: &mut impl Reader,
    reader: &ShareRecipient,
    stamp: &ReadStamp,
    query: &str,
    now: u64,
) -> Result<Vec<(std::cmp::Reverse<u32>, String, String)>> {
    let Some(index) = store.index(&address(stamp, reader)?)? else {
        return Ok(Vec::new());
    };
    check(now > 0)?;
    // Score each approved text independently. A withdrawn document must
    // never change another document's rank through corpus statistics.
    let mut ranked = Vec::new();
    for (id, expires) in index.entries {
        if now >= expires {
            continue;
        }
        let key = share_key(&id)?;
        let Some(j) = store.journal(&key)? else {
            continue;
        };
        if j.intent.stamp != *stamp
            || j.intent.expires != expires
            || !j.recall_recipients().is_some_and(|r| r.contains(reader))
        {
            continue;
        }
        let text = j.intent.fact.as_deref().ok_or_else(denied)?;
        if !bm_core::memory::has_recall_delivery_lexical_anchor(query, text) {
            continue;
        }
        let score = bm_core::memory::score_recall_delivery_texts(
            query,
            &[bm_core::memory::RecallDeliveryText {
                candidate_id: &id,
                text,
            }],
        );
        ranked.push((std::cmp::Reverse(score[0].score), key, j.seal));
    }
    ranked.sort_unstable();
    Ok(ranked)
}

#[inline(never)]
fn load_boxed_journal(store: &mut impl Reader, key: &str) -> Result<Option<Box<Journal>>> {
    Ok(store.journal(key)?.map(Box::new))
}

#[inline(never)]
fn load_share_turns(
    store: &mut impl Reader,
    sources: &[Source],
) -> Result<Option<Vec<Box<TranscriptTurnRecord>>>> {
    sources.iter().map(|s| store.turn(s)).collect()
}

#[inline(never)]
fn recall_share_text_digest(
    journal: &Journal,
    turns: &[Box<TranscriptTurnRecord>],
    now: u64,
    reader: &ShareRecipient,
) -> Result<Option<String>> {
    let Ok(text) = journal.recall_text(turns, now, reader) else {
        return Ok(None);
    };
    Ok(Some(digest(&text)?))
}

#[inline(never)]
fn resolve_ranked_shares(
    store: &mut impl Reader,
    ranked: Vec<(std::cmp::Reverse<u32>, String, String)>,
    limit: usize,
    now: u64,
    reader: &ShareRecipient,
) -> Result<Option<Selection>> {
    let mut selected = Vec::new();
    let mut expiry = u64::MAX;
    let mut delivered = BTreeSet::new();
    for (_, key, seal) in ranked {
        let Some(j) = load_boxed_journal(store, &key)? else {
            continue;
        };
        if j.seal != seal {
            continue;
        }
        let Some(turns) = load_share_turns(store, &j.intent.sources)? else {
            continue;
        };
        let Some(text_digest) = recall_share_text_digest(&j, &turns, now, reader)? else {
            continue;
        };
        if !delivered.insert(text_digest) {
            continue;
        }
        expiry = expiry.min(j.intent.expires);
        selected.push((key, j, turns));
        if selected.len() >= limit.min(MAX_DELIVERY) {
            break;
        }
    }
    if selected.is_empty() {
        return Ok(None);
    }
    Ok(Some(Selection {
        selected,
        now,
        expiry,
    }))
}
impl Selection {
    #[inline(never)]
    pub(crate) fn disclose(
        self,
        store: &StorePlatform,
        root: &SubjectAuthorityRoot,
        runtime: &MemoryRuntime,
    ) -> Result<Vec<SharedFactHit>> {
        let Self {
            selected,
            now,
            expiry,
        } = self;
        store.verify_share_batch(
            root,
            selected
                .iter()
                .map(|(key, j, turns)| (key.as_str(), j.as_ref(), turns.as_slice())),
        )?;
        let (_, _, end) = runtime.share_mount()?;
        check(end >= now && end < expiry)?;
        let mut hits = Vec::with_capacity(selected.len());
        for (_, j, _) in selected {
            hits.push(SharedFactHit {
                version: digest(&j.intent)?,
                text: j.intent.fact.ok_or_else(denied)?,
            });
        }
        Ok(hits)
    }
}
