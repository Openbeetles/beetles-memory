pub(super) mod open_delete;
use super::compact_turn_items::{
    item_chunk_key, MAX_RECLAIM_CHUNKS_PER_STEP, NS_TX_ITEM, NS_TX_OBS,
};
use super::soul_ops::bare_hex_sha256;
use super::store::CompactEspStore;
use super::store::CompactMutation;
use super::turn_transcript_ops::NS_TX_CONV;
use super::MemoryRuntime;
use bm_core::memory::{
    canonical_turn_learning_digest, CanonicalTurnDelta, ConversationCatalogEntry, ConversationKey,
    HostOpaqueRef, PostTurnLearningEvidenceV3, PrivateFactScope, TranscriptCatalogLifecycle,
    TranscriptLifecycleState, TranscriptLifecycleTransition, TranscriptRedactionState,
    TranscriptReplayView, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) const NS_ORDER: &str = "tx_order";
pub(super) const NS_SCOPE: &str = "tx_scope";
pub(super) const NS_TURN_ID: &str = "tx_id";
pub(super) const NS_APPLIED: &str = "tx_applied";
pub(super) const NS_TX_RECLAIM: &str = "tx_reclaim";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ReclaimTargetV1 {
    pub append_pages: bool,
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub single_turn_seq: Option<u64>,
    #[serde(default)]
    pub total_chunks: u16,
    #[serde(default)]
    pub next_chunk: u16,
}

fn invalid() -> Error {
    Error::config_code("compact_esp_transcript", "transcript_reference_mismatch")
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Boundary {
    through: u64,
    generation: u64,
    at: u64,
    action: TranscriptLifecycleTransition,
}

// Message disclosure uses the same authority gate for all public views.
// RawOwnerOnly is the sole view that can include otherwise private messages.
const CATALOG_VIEWS: [TranscriptReplayView; 2] = [
    TranscriptReplayView::HostUi,
    TranscriptReplayView::RawOwnerOnly,
];
pub(super) fn catalog_slot(
    view: TranscriptReplayView,
    lifecycle: TranscriptCatalogLifecycle,
) -> usize {
    2 * usize::from(view == TranscriptReplayView::RawOwnerOnly)
        + usize::from(lifecycle == TranscriptCatalogLifecycle::ActiveAndArchived)
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Summary {
    turns: u64,
    messages: u64,
    active: u64,
    first: Option<u64>,
    last: Option<u64>,
    #[serde(default = "PreviewOrigin::unindexed")]
    preview: PreviewOrigin,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum PreviewOrigin {
    Unindexed,
    #[default]
    Empty,
    Turn {
        observed: u64,
        sequence: u64,
    },
}
impl PreviewOrigin {
    fn unindexed() -> Self {
        Self::Unindexed
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn older_catalog_slot_requires_a_verified_source_before_exposing_a_later_preview() {
        let key = ConversationKey::new("space", "channel", "conversation").unwrap();
        let registry =
            bm_core::memory::SubjectRegistry::single_agent_default("owner", "agent").unwrap();
        let runtime =
            bm_core::memory::SubjectScopedRuntime::single_agent_default("owner", "agent", None)
                .unwrap();
        let scope = PrivateFactScope::resolve(&registry, &runtime).unwrap();
        let mut old = Head::empty(&key, &scope);
        old.views[0] = bm_core::compact_runtime::json::from_slice(
            br#"{"turns":2,"messages":3,"active":2,"first":36,"last":48}"#,
        )
        .unwrap();
        assert!(old.needs_preview_index());
        assert_eq!(old.preview_origin(0), Some((1, 36)));
        let mut rebuilt = old.start_preview_rebuild();
        rebuilt.views[0] = old.views[0];
        rebuilt.views[0].preview = PreviewOrigin::Turn {
            observed: 48,
            sequence: 2,
        };
        old.verify_rebuilt_views(&rebuilt).unwrap();
        assert!(!rebuilt.needs_preview_index());
        assert_eq!(rebuilt.preview_origin(0), Some((2, 48)));
        rebuilt.views[0].messages -= 1;
        assert!(old.verify_rebuilt_views(&rebuilt).is_err());
    }
}

impl Summary {
    fn observe(&mut self, turn: &TranscriptTurnRecord, view: TranscriptReplayView) {
        let mut any = false;
        for message in turn.visible_session_messages(view) {
            any = true;
            self.messages += 1;
            self.first = Some(
                self.first
                    .map_or(message.observed_at, |t| t.min(message.observed_at)),
            );
            self.last = Some(
                self.last
                    .map_or(message.observed_at, |t| t.max(message.observed_at)),
            );
        }
        if any {
            if self.preview != PreviewOrigin::Unindexed {
                if let Some(message) = turn.catalog_preview_message(view, false, None) {
                    let candidate = (message.observed_at, turn.sequence);
                    if !matches!(self.preview,PreviewOrigin::Turn{observed,sequence} if (observed,sequence)<=candidate)
                    {
                        self.preview = PreviewOrigin::Turn {
                            observed: message.observed_at,
                            sequence: turn.sequence,
                        };
                    }
                }
            }
            self.turns += 1;
            self.active += u64::from(turn.lifecycle_state == TranscriptLifecycleState::Active);
        }
    }
}
type TurnState = (TranscriptLifecycleState, TranscriptRedactionState);
const STATES: [TurnState; 7] = [
    (
        TranscriptLifecycleState::Active,
        TranscriptRedactionState::RawAvailable,
    ),
    (
        TranscriptLifecycleState::Archived,
        TranscriptRedactionState::RawAvailable,
    ),
    (
        TranscriptLifecycleState::Archived,
        TranscriptRedactionState::Masked,
    ),
    (
        TranscriptLifecycleState::Masked,
        TranscriptRedactionState::Masked,
    ),
    (
        TranscriptLifecycleState::RawDeleted,
        TranscriptRedactionState::RawDeleted,
    ),
    (
        TranscriptLifecycleState::Superseded,
        TranscriptRedactionState::RawAvailable,
    ),
    (
        TranscriptLifecycleState::Superseded,
        TranscriptRedactionState::Masked,
    ),
];

fn state_slot(state: TurnState) -> Result<usize> {
    STATES.iter().position(|s| *s == state).ok_or_else(invalid)
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Head {
    source_scope: Box<PrivateFactScope>,
    pub key: ConversationKey,
    pub revision: u64,
    pub digest: String,
    pub last: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_settled: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub active_turn_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_item_seq: u64,
    pub generation: u64,
    pub messages: u64,
    views: Box<[Summary; 4]>,
    catalog_revisions: [u64; 4],
    states: [u64; 7],
    pub scrubbed_through: u64,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub scrubbed_through_chunk: u16,
    archive: Option<Boundary>,
    mask: Option<Boundary>,
    delete: Option<Boundary>,
}

impl Head {
    pub(super) fn needs_preview_index(&self) -> bool {
        self.views
            .iter()
            .any(|v| v.preview == PreviewOrigin::Unindexed)
    }
    pub(super) fn start_preview_rebuild(&self) -> Box<Self> {
        let mut fresh = Box::new(self.clone());
        *fresh.views = [Summary::default(); 4];
        fresh
    }
    pub(super) fn verify_rebuilt_views(&self, rebuilt: &Head) -> Result<()> {
        for (stored, new) in self.views.iter().zip(rebuilt.views.iter()) {
            let mut expected = *stored;
            if expected.preview == PreviewOrigin::Unindexed {
                expected.preview = new.preview;
            }
            if expected != *new {
                return Err(invalid());
            }
        }
        Ok(())
    }
    pub(super) fn preview_origin(&self, slot: usize) -> Option<(u64, u64)> {
        let view = &self.views[slot];
        match view.preview {
            PreviewOrigin::Turn { sequence, observed } => Some((sequence, observed)),
            PreviewOrigin::Empty => None,
            // Older heads know the true time minimum. A single bounded read
            // may prove a preview at that time until an explicit repair.
            PreviewOrigin::Unindexed => view.first.map(|t| (self.visible_start(), t)),
        }
    }
    fn empty(key: &ConversationKey, scope: &PrivateFactScope) -> Self {
        Self {
            source_scope: Box::new(scope.clone()),
            key: key.clone(),
            revision: 0,
            digest: String::new(),
            last: 0,
            last_settled: 0,
            active_turn_id: None,
            active_turn_seq: 0,
            next_item_seq: 0,
            generation: 0,
            messages: 0,
            views: Box::new([Summary::default(); 4]),
            catalog_revisions: [0; 4],
            states: [0; 7],
            scrubbed_through: 0,
            scrubbed_through_chunk: 0,
            archive: None,
            mask: None,
            delete: None,
        }
    }
    pub fn effective_settled_last(&self) -> u64 {
        if self.active_turn_id.is_some() {
            self.last_settled
        } else {
            self.last
        }
    }
    pub fn next(&self) -> Result<u64> {
        self.last.checked_add(1).ok_or_else(invalid)
    }
    pub fn record_settled_turn(&mut self, turn: &TranscriptTurnRecord, digest: &str) -> Result<()> {
        if turn.key != self.key || !self.source_scope.permits_turn(turn) {
            return Err(invalid());
        }
        self.last_settled = self.last_settled.max(turn.sequence);
        let messages = (turn.input_messages.len() + turn.assistant_messages.len()) as u64;
        self.messages = self.messages.checked_add(messages).ok_or_else(invalid)?;
        let slot = state_slot((turn.lifecycle_state, turn.redaction_state))?;
        self.states[slot] = self.states[slot].checked_add(1).ok_or_else(invalid)?;
        self.observe(turn);
        self.bump(digest.as_bytes())
    }
    pub fn append(&mut self, turn: &TranscriptTurnRecord, digest: &str) -> Result<()> {
        if self.active_turn_id.is_some() {
            return Err(Error::conflict(
                "compact_esp_transcript",
                "open_turn_in_progress",
            ));
        }
        if turn.sequence != self.next()?
            || turn.key != self.key
            || !self.source_scope.permits_turn(turn)
        {
            return Err(invalid());
        }
        self.last = turn.sequence;
        self.last_settled = turn.sequence;
        let messages = (turn.input_messages.len() + turn.assistant_messages.len()) as u64;
        self.messages = self.messages.checked_add(messages).ok_or_else(invalid)?;
        let slot = state_slot((turn.lifecycle_state, turn.redaction_state))?;
        self.states[slot] = self.states[slot].checked_add(1).ok_or_else(invalid)?;
        self.observe(turn);
        self.bump(digest.as_bytes())
    }
    pub fn observe(&mut self, turn: &TranscriptTurnRecord) {
        if !turn.is_searchable_for_presentation() {
            return;
        }
        for (i, view) in CATALOG_VIEWS.into_iter().enumerate() {
            let base = 2 * i;
            if turn.lifecycle_state == TranscriptLifecycleState::Active {
                self.views[base].observe(turn, view);
            }
            self.views[base + 1].observe(turn, view);
        }
    }
    pub fn visible_catalog(&self, slot: usize) -> ConversationCatalogEntry {
        let v = &self.views[slot];
        let revision = self.catalog_revisions[slot];
        let digest = bare_hex_sha256(
            "esp_disclosed_catalog",
            &[
                self.key.storage_key().as_bytes(),
                &(slot as u64).to_be_bytes(),
                &revision.to_be_bytes(),
                &v.turns.to_be_bytes(),
                &v.messages.to_be_bytes(),
                &v.first.unwrap_or(0).to_be_bytes(),
                &v.last.unwrap_or(0).to_be_bytes(),
            ],
        );
        ConversationCatalogEntry {
            key: self.key.clone(),
            title: None,
            active_turn_id: None,
            preview: None,
            visible_turn_count: v.turns,
            visible_message_count: v.messages,
            first_visible_observed_at: v.first,
            last_visible_observed_at: v.last,
            archived: v.turns != 0 && v.active == 0,
            head_revision: revision,
            head_digest: format!("sha256:{digest}"),
        }
    }
    pub fn visible_start(&self) -> u64 {
        self.mask
            .map_or(0, |m| m.through)
            .max(self.delete.map_or(0, |m| m.through))
            .saturating_add(1)
    }
    pub(super) fn bump(&mut self, change: &[u8]) -> Result<()> {
        self.revision = self.revision.checked_add(1).ok_or_else(invalid)?;
        self.digest = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_transcript_head_revision",
                &[
                    self.digest.as_bytes(),
                    self.key.storage_key().as_bytes(),
                    &self.revision.to_be_bytes(),
                    change
                ]
            )
        );
        Ok(())
    }
    pub fn revoke_generation(
        &mut self,
        action: TranscriptLifecycleTransition,
        id: Option<&str>,
        at: u64,
    ) -> Result<()> {
        self.generation = self.generation.checked_add(1).ok_or_else(invalid)?;
        let change =
            bm_core::compact_runtime::json::to_vec(&(action, id, at)).map_err(|_| invalid())?;
        self.bump(&change)
    }
    pub(super) fn apply_state_transition(
        &mut self,
        from: (TranscriptLifecycleState, TranscriptRedactionState),
        to: (TranscriptLifecycleState, TranscriptRedactionState),
    ) -> Result<()> {
        if from == to {
            return Ok(());
        }
        let f = state_slot(from)?;
        let t = state_slot(to)?;
        self.states[f] = self.states[f].checked_sub(1).ok_or_else(invalid)?;
        self.states[t] = self.states[t].checked_add(1).ok_or_else(invalid)?;
        Ok(())
    }

    pub fn bulk_transition(
        &mut self,
        action: TranscriptLifecycleTransition,
        at: u64,
    ) -> Result<u64> {
        let mut counts = [0u64; 7];
        let mut affected = 0u64;
        for (slot, (prior, count)) in STATES.into_iter().zip(self.states).enumerate() {
            let next = state_slot(action.states_after(prior.0, prior.1))?;
            counts[next] = counts[next].checked_add(count).ok_or_else(invalid)?;
            if next != slot {
                affected = affected.checked_add(count).ok_or_else(invalid)?;
            }
        }
        if affected == 0 {
            return Ok(0);
        }
        self.states = counts;
        self.revoke_generation(action, None, at)?;
        let mark = Some(Boundary {
            through: self.last,
            generation: self.generation,
            at,
            action,
        });
        match action {
            TranscriptLifecycleTransition::DeleteRaw => {
                self.delete = mark;
                *self.views = [Summary::default(); 4];
            }
            TranscriptLifecycleTransition::Mask => {
                self.mask = mark;
                *self.views = [Summary::default(); 4];
            }
            TranscriptLifecycleTransition::Archive => {
                self.archive = mark;
                for slots in self.views.chunks_exact_mut(2) {
                    slots[0] = Summary::default();
                    slots[1].active = 0;
                }
            }
            TranscriptLifecycleTransition::Restore => {
                self.archive = mark;
                for slots in self.views.chunks_exact_mut(2) {
                    slots[1].active = slots[1].turns;
                    slots[0] = slots[1];
                }
            }
        }
        Ok(affected)
    }
    fn apply(&self, turn: &mut TranscriptTurnRecord, seen: u64) {
        let mut marks = [
            self.archive.as_ref(),
            self.mask.as_ref(),
            self.delete.as_ref(),
        ];
        marks.sort_unstable_by_key(|m| m.map_or(0, |v| v.generation));
        for mark in marks.into_iter().flatten() {
            if turn.sequence <= mark.through && seen < mark.generation {
                turn.apply_lifecycle_transition(mark.action, mark.at);
            }
        }
    }
    pub fn pending_delete(&self) -> u64 {
        self.delete
            .map_or(0, |v| v.through)
            .saturating_sub(self.scrubbed_through)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct AppliedState {
    generation: u64,
    active: bool,
    raw_available: bool,
}
#[derive(Serialize, Deserialize)]
pub(super) struct TurnReceipt {
    pub sequence: u64,
    pub input: String,
    pub digest: String,
}

fn transcript_head_key(key: &ConversationKey, subject_id: &str) -> String {
    bare_hex_sha256(
        "esp_transcript_head",
        &[
            key.memory_space_id.as_bytes(),
            subject_id.as_bytes(),
            key.channel_id.as_bytes(),
            key.conversation_id.as_bytes(),
        ],
    )
}

fn sequence_key(head: &str, sequence: u64) -> String {
    format!("{head}:{sequence:016x}")
}

fn receipt_key(head: &str, id: &str) -> String {
    bare_hex_sha256("esp_transcript_turn_id", &[head.as_bytes(), id.as_bytes()])
}

impl Head {
    pub(super) fn verified_sequence_boxed(
        &self,
        seq: u64,
        turn: Box<TranscriptTurnRecord>,
        applied: Option<AppliedState>,
    ) -> Result<Box<TranscriptTurnRecord>> {
        self.verified_sequence(seq, turn, applied)
    }

    fn verified_sequence(
        &self,
        seq: u64,
        mut turn: Box<TranscriptTurnRecord>,
        applied: Option<AppliedState>,
    ) -> Result<Box<TranscriptTurnRecord>> {
        if turn.sequence != seq || turn.key != self.key || !self.source_scope.permits_turn(&turn) {
            return Err(invalid());
        }
        if self.generation != 0 {
            self.apply(&mut turn, applied.map_or(0, |state| state.generation));
        }
        Ok(turn)
    }
}

#[inline(never)]
fn hydrate_share_turn_items_from_reader(
    head_hash: &str,
    seq: u64,
    chunk_count: u16,
    turn: &mut TranscriptTurnRecord,
    read: &mut impl FnMut(&str, &str) -> Result<Option<Box<[u8]>>>,
) -> Result<()> {
    use super::compact_turn_items::{append_compact_item_to_session_parts, CompactTurnItemChunkV1};
    use bm_core::compact_runtime::json::from_slice;
    if chunk_count == 0
        || turn.redaction_state == TranscriptRedactionState::RawDeleted
        || !turn.input_messages.is_empty()
        || !turn.assistant_messages.is_empty()
    {
        return Ok(());
    }
    for idx in 0..chunk_count {
        let ckey = item_chunk_key(head_hash, seq, idx);
        if let Some(raw) = read(NS_TX_ITEM, &ckey)? {
            let chunk = from_slice::<Box<CompactTurnItemChunkV1>>(&raw).map_err(|_| invalid())?;
            for item in &chunk.items {
                append_compact_item_to_session_parts(
                    item,
                    &turn.turn_id,
                    &turn.actor,
                    &mut turn.input_messages,
                    &mut turn.assistant_messages,
                );
            }
        }
    }
    Ok(())
}

/// Resolve one sealed source under the caller's exclusive authority lock.
/// The recipient is never mounted on the sender's private transcript.
pub(super) fn share_source_locked(
    i: &crate::store::sharing::Source,
    mut read: impl FnMut(&str, &str) -> Result<Option<Box<[u8]>>>,
) -> Result<Box<TranscriptTurnRecord>> {
    use super::compact_turn_doc::{into_turn_record_boxed, CompactStoredTurnV1};
    use super::turn_transcript_ops::NS_TX_TURN;
    use bm_core::compact_runtime::json::from_slice;

    let address = transcript_head_key(&i.key, &i.sender.agent.owner_component());
    let head = from_slice::<Box<Head>>(&read(NS_TX_CONV, &address)?.ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if head.key != i.key
        || i.sequence == 0
        || i.sequence > head.last
        || !i.permits_source_scope(&head.source_scope)
    {
        return Err(invalid());
    }
    let receipt = from_slice::<TurnReceipt>(
        &read(NS_TURN_ID, &receipt_key(&address, &i.turn_id))?.ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    if receipt.sequence != i.sequence {
        return Err(invalid());
    }
    let key = sequence_key(&address, i.sequence);
    let state = read(NS_APPLIED, &key)?
        .map(|raw| from_slice::<AppliedState>(&raw).map_err(|_| invalid()))
        .transpose()?;
    let stored =
        from_slice::<Box<CompactStoredTurnV1>>(&read(NS_TX_TURN, &key)?.ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    let chunk_count = stored.head.item_chunk_count;
    let mut turn = into_turn_record_boxed(*stored).map_err(|_| invalid())?;
    hydrate_share_turn_items_from_reader(&address, i.sequence, chunk_count, &mut turn, &mut read)?;
    let turn = head.verified_sequence(i.sequence, turn, state)?;
    // Bulk withdrawals leave valid source references below the visible floor.
    // Resolve the lifecycle overlay before checking that no raw source survived.
    if turn.turn_id != i.turn_id
        || (i.sequence < head.visible_start()
            && turn.redaction_state == TranscriptRedactionState::RawAvailable)
    {
        return Err(invalid());
    }
    Ok(turn)
}

impl MemoryRuntime {
    pub(super) fn head_key(&self, key: &ConversationKey) -> String {
        transcript_head_key(key, &self.config.subject_id)
    }
    pub(super) fn owner_key(&self) -> String {
        bare_hex_sha256(
            "esp_transcript_owner",
            &[
                self.config.memory_space_id.as_bytes(),
                self.config.fact_partition.digest().as_bytes(),
            ],
        )
    }
    pub(super) fn seq_key(&self, key: &ConversationKey, sequence: u64) -> String {
        sequence_key(&self.head_key(key), sequence)
    }
    pub(super) fn id_key(&self, key: &ConversationKey, id: &str) -> String {
        receipt_key(&self.head_key(key), id)
    }
    #[inline(never)]
    pub(super) fn read_head(&self, key: &ConversationKey) -> Result<Box<Head>> {
        let head = self.load_head(key)?;
        self.authorize_transcript_head(&head)?;
        if head.last == 0 {
            self.scoped_meta(key)?;
        }
        Ok(head)
    }

    pub(super) fn authorize_transcript_head(&self, head: &Head) -> Result<()> {
        if head.source_scope.as_ref() != self.config.fact_partition.scope() {
            return Err(Error::config_code(
                "conversation_transcript_scope",
                "source_scope_mismatch",
            ));
        }
        Ok(())
    }

    pub(super) fn read_learning_head(&self, key: &ConversationKey) -> Result<Box<Head>> {
        let head = self.load_head(key)?;
        head.source_scope.authorize_learning_worker(
            &self.config.subject_registry,
            &self.config.scoped_runtime,
        )?;
        Ok(head)
    }

    fn load_head(&self, key: &ConversationKey) -> Result<Box<Head>> {
        if key.memory_space_id != self.config.memory_space_id {
            return Err(Error::config_code(
                "conversation_transcript_scope",
                "foreign_memory_space",
            ));
        }
        let head = self
            .config
            .store
            .get_json_boxed::<Head>(NS_TX_CONV, &self.head_key(key))?
            .unwrap_or_else(|| Box::new(Head::empty(key, self.config.fact_partition.scope())));
        if &head.key != key {
            return Err(invalid());
        }
        Ok(head)
    }
    pub(super) fn receipt(&self, key: &ConversationKey, id: &str) -> Result<Option<TurnReceipt>> {
        self.config
            .store
            .get_json(NS_TURN_ID, &self.id_key(key, id))
    }
    pub(super) fn input_digest(
        &self,
        delta: &CanonicalTurnDelta,
        refs: &[HostOpaqueRef],
        evidence: Option<&PostTurnLearningEvidenceV3>,
    ) -> Result<String> {
        let source = self.config.fact_partition.scope();
        let host =
            bm_core::compact_runtime::json::to_vec(&(refs, source)).map_err(|_| invalid())?;
        Ok(bare_hex_sha256(
            "esp_transcript_operation",
            &[
                canonical_turn_learning_digest(delta)?.as_bytes(),
                &host,
                evidence
                    .map_or("", |e| e.learning_evidence_digest.as_str())
                    .as_bytes(),
            ],
        ))
    }
    pub(super) fn check_receipt(
        &self,
        head: &Head,
        id: &str,
        input: &str,
    ) -> Result<Option<TurnReceipt>> {
        let receipt = self.receipt(&head.key, id)?;
        if receipt
            .as_ref()
            .is_some_and(|r| r.sequence == 0 || r.sequence > head.last)
        {
            return Err(invalid());
        }
        if receipt.as_ref().is_some_and(|r| r.input != input) {
            return Err(Error::config_code(
                "memory_write_transaction",
                "turn_operation_inputs_conflict",
            ));
        }
        Ok(receipt)
    }
    pub(super) fn turn_records(
        &self,
        key: &ConversationKey,
        record: &TranscriptTurnRecord,
        input: String,
    ) -> Result<(String, Vec<CompactMutation>)> {
        let address = self.seq_key(key, record.sequence);
        let put = super::compact_turn_doc::put_turn_record_serialized(&address, record)?;
        let CompactMutation::PutJson { raw_json, .. } = &put else {
            unreachable!()
        };
        let digest = format!("sha256:{:x}", Sha256::digest(raw_json));
        let seal = CompactEspStore::put_json_serialized(
            NS_TURN_ID,
            &self.id_key(key, &record.turn_id),
            &TurnReceipt {
                sequence: record.sequence,
                input,
                digest: digest.clone(),
            },
        )?;
        Ok((digest, vec![put, seal]))
    }
    #[inline(never)]
    pub(super) fn put_v32_turn_receipt_record(
        &self,
        key: &ConversationKey,
        turn_id: &str,
        sequence: u64,
        stored_digest: String,
    ) -> Result<CompactMutation> {
        CompactEspStore::put_json_serialized(
            NS_TURN_ID,
            &self.id_key(key, turn_id),
            &TurnReceipt {
                sequence,
                input: format!("v32:begin:{turn_id}"),
                digest: stored_digest,
            },
        )
    }
    pub(super) fn order_key(&self, slot: usize, observed: u64, key: &ConversationKey) -> String {
        // 00 00 terminates a component; 00 01 represents an embedded NUL.
        // This preserves the lexical ordering of arbitrary UTF-8 identifiers.
        format!(
            "{}:{}:{:016x}:{}\0\0{}",
            self.owner_key(),
            slot,
            !observed,
            key.conversation_id.replace('\0', "\0\u{1}"),
            key.channel_id.replace('\0', "\0\u{1}")
        )
    }
    pub(super) fn catalog_scope(&self, channel: Option<&str>) -> String {
        let owner = self.owner_key();
        channel.map_or(owner.clone(), |channel| {
            bare_hex_sha256(
                "esp_catalog_channel",
                &[owner.as_bytes(), channel.as_bytes()],
            )
        })
    }
    pub(super) fn save_head(
        &self,
        old: &Head,
        head: &mut Head,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let key = &head.key;
        let id = self.head_key(key);
        let changed = std::array::from_fn::<_, 4, _>(|slot| old.views[slot] != head.views[slot]);
        for (slot, changed) in changed.into_iter().enumerate() {
            if !changed {
                continue;
            }
            head.catalog_revisions[slot] = old.catalog_revisions[slot]
                .checked_add(1)
                .ok_or_else(invalid)?;
            let old_order = old.views[slot].last.map(|t| self.order_key(slot, t, key));
            let next_order = head.views[slot].last.map(|t| self.order_key(slot, t, key));
            if old_order != next_order {
                if let Some(key) = old_order {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_ORDER.into(),
                        key,
                    });
                }
                if let Some(key) = next_order {
                    records.push(CompactEspStore::put_json_serialized(NS_ORDER, &key, &id)?);
                }
            }
        }
        self.stage_cursor_key(records)?;
        if changed.iter().any(|c| *c) {
            for scope in [
                self.catalog_scope(None),
                self.catalog_scope(Some(&key.channel_id)),
            ] {
                let mut revisions = self
                    .config
                    .store
                    .get_json::<[u64; 4]>(NS_SCOPE, &scope)?
                    .unwrap_or_default();
                for (slot, changed) in changed.into_iter().enumerate() {
                    if changed {
                        revisions[slot] = revisions[slot].checked_add(1).ok_or_else(invalid)?;
                    }
                }
                records.push(CompactEspStore::put_json_serialized(
                    NS_SCOPE, &scope, &revisions,
                )?);
            }
        }
        records.push(CompactEspStore::put_json_serialized(NS_TX_CONV, &id, head)?);
        Ok(())
    }
    #[inline(always)]
    pub(super) fn read_sequence(&self, head: &Head, seq: u64) -> Result<Box<TranscriptTurnRecord>> {
        self.read_sequence_with_limit(head, seq, usize::MAX)
    }

    pub(super) fn read_sequence_with_limit(
        &self,
        head: &Head,
        seq: u64,
        limit: usize,
    ) -> Result<Box<TranscriptTurnRecord>> {
        let key = &head.key;
        let skey = self.seq_key(key, seq);
        let turn = self
            .load_stored_turn_boxed(&skey, limit)?
            .ok_or_else(invalid)?;
        let applied = if head.generation != 0 {
            self.config
                .store
                .get_json::<AppliedState>(NS_APPLIED, &skey)?
        } else {
            None
        };
        head.verified_sequence(seq, turn, applied)
    }
    pub(super) fn materialize_turn(
        &self,
        head: &Head,
        turn: &TranscriptTurnRecord,
        records: &mut Vec<CompactMutation>,
    ) -> Result<()> {
        let skey = self.seq_key(&head.key, turn.sequence);
        if let Some(mut existing) = self.load_stored_turn_raw_boxed(&skey, usize::MAX)? {
            super::compact_turn_doc::update_stored_turn_lifecycle_boxed(&mut existing, turn);
            records.push(super::compact_turn_doc::put_stored_turn_boxed(
                &skey, &existing,
            )?);
        } else {
            records.push(super::compact_turn_doc::put_turn_record_serialized(
                &skey, turn,
            )?);
        }
        let state = AppliedState {
            generation: head.generation,
            active: turn.lifecycle_state == TranscriptLifecycleState::Active,
            raw_available: turn.redaction_state == TranscriptRedactionState::RawAvailable,
        };
        records.push(CompactEspStore::put_json_serialized(
            NS_APPLIED, &skey, &state,
        )?);
        if turn.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            records.push(CompactMutation::DeleteJson {
                namespace: super::turn_transcript_ops::NS_TX_ATTR.into(),
                key: skey,
            });
        }
        Ok(())
    }
    /// A projection references an already committed turn. Its indexed identity
    /// and withdrawal marks are sufficient to decide source eligibility.
    #[inline(never)]
    pub(super) fn continuity_source_active(
        &self,
        head: &Head,
        id: &str,
        sequence: u64,
    ) -> Result<bool> {
        let key = &head.key;
        let Some(receipt) = self.receipt(key, id)? else {
            return Ok(false);
        };
        if receipt.sequence != sequence
            || receipt.sequence < head.visible_start()
            || receipt.sequence > head.last
        {
            return Ok(false);
        }
        let state = self
            .config
            .store
            .get_json::<AppliedState>(NS_APPLIED, &self.seq_key(key, receipt.sequence))?
            .unwrap_or(AppliedState {
                generation: 0,
                active: true,
                raw_available: true,
            });
        if !state.raw_available {
            return Ok(false);
        }
        Ok(head
            .archive
            .filter(|mark| mark.through >= receipt.sequence && mark.generation > state.generation)
            .map_or(state.active, |mark| {
                mark.action == TranscriptLifecycleTransition::Restore
            }))
    }
    pub(super) fn attrs_changed(&self, head: &mut Head, changes: &[u8]) -> Result<()> {
        head.generation = head.generation.checked_add(1).ok_or_else(invalid)?;
        head.bump(changes)
    }
    pub(super) fn governed_turn(
        &self,
        head: &Head,
        id: &str,
    ) -> Result<Option<Box<TranscriptTurnRecord>>> {
        let Some(receipt) = self.receipt(&head.key, id)? else {
            return Ok(None);
        };
        let turn = self.read_sequence(head, receipt.sequence)?;
        if turn.turn_id != id {
            return Err(invalid());
        }
        Ok(Some(turn))
    }
    pub(super) fn change_transcript_state(
        &self,
        key: &ConversationKey,
        id: Option<&str>,
        transition: TranscriptLifecycleTransition,
        now: u64,
    ) -> Result<(usize, Vec<String>, u64)> {
        let old = self.read_head(key)?;
        if old.last == 0 {
            if id.is_some() || self.scoped_meta(key)?.is_none() {
                return Err(Error::not_found(
                    "compact_esp_transcript",
                    "conversation not found",
                ));
            }
            return Ok((0, Vec::new(), 0));
        }
        if old
            .active_turn_id
            .as_deref()
            .is_some_and(|active| id.is_none_or(|target| target == active))
        {
            if transition != TranscriptLifecycleTransition::DeleteRaw {
                return Err(Error::conflict(
                    "compact_esp_transcript",
                    "open_turn_in_progress",
                ));
            }
            return self.erase_active_turn(&old, id.is_none(), now);
        }
        let mut head = old.clone();
        let mut records = Vec::new();
        let mut affected = Vec::new();
        let mut affected_sequence = None;
        let mut extra_pending = 0u64;
        let count = if let Some(id) = id {
            let Some(receipt) = self.receipt(key, id)? else {
                return Err(Error::not_found("compact_esp_transcript", "turn not found"));
            };
            let skey = self.seq_key(key, receipt.sequence);
            let (chunk_count, has_obs) = self
                .load_stored_turn_raw_boxed(&skey, usize::MAX)?
                .map_or((0, false), |s| {
                    (
                        s.head.item_chunk_count,
                        s.head
                            .v32_ext
                            .as_deref()
                            .is_some_and(|e| e.has_execution_observation),
                    )
                });
            let mut turn = self.read_sequence(&old, receipt.sequence)?;
            let before = (turn.lifecycle_state, turn.redaction_state);
            if matches!(
                before.0,
                TranscriptLifecycleState::Superseded | TranscriptLifecycleState::RawDeleted
            ) && transition == TranscriptLifecycleTransition::Restore
            {
                return Err(Error::conflict(
                    "compact_esp_transcript",
                    "terminal_or_superseded_turn_cannot_be_restored",
                ));
            }
            turn.apply_lifecycle_transition(transition, now);
            if before == (turn.lifecycle_state, turn.redaction_state) {
                return Ok((0, Vec::new(), head.pending_delete()));
            }
            let from = state_slot(before)?;
            let to = state_slot((turn.lifecycle_state, turn.redaction_state))?;
            head.states[from] = head.states[from].checked_sub(1).ok_or_else(invalid)?;
            head.states[to] = head.states[to].checked_add(1).ok_or_else(invalid)?;
            head.revoke_generation(transition, Some(id), now)?;
            self.materialize_turn(&head, &turn, &mut records)?;
            if transition == TranscriptLifecycleTransition::DeleteRaw {
                if has_obs {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_TX_OBS.into(),
                        key: skey.clone(),
                    });
                }
                if chunk_count > 0 {
                    let hkey = self.head_key(key);
                    let inline_end = chunk_count.min(MAX_RECLAIM_CHUNKS_PER_STEP);
                    for idx in 0..inline_end {
                        records.push(CompactMutation::DeleteJson {
                            namespace: NS_TX_ITEM.into(),
                            key: item_chunk_key(&hkey, turn.sequence, idx),
                        });
                    }
                    if chunk_count > inline_end {
                        extra_pending = 1;
                        let target = ReclaimTargetV1 {
                            append_pages: false,
                            key: key.clone(),
                            single_turn_seq: Some(turn.sequence),
                            total_chunks: chunk_count,
                            next_chunk: inline_end,
                        };
                        records.push(CompactEspStore::put_json_serialized(
                            NS_TX_RECLAIM,
                            &format!("{}:{}:{:016x}", self.owner_key(), hkey, turn.sequence),
                            &target,
                        )?);
                    }
                }
            }
            affected_sequence = Some(turn.sequence);
            // Recompute per-view extrema by streaming each authoritative record,
            // including the staged replacement. No turn array survives a read.
            *head.views = [Summary::default(); 4];
            for seq in 1..=head.effective_settled_last() {
                if seq == turn.sequence {
                    head.observe(&turn)
                } else {
                    head.observe(self.read_sequence(&old, seq)?.as_ref())
                }
            }
            affected.push(id.to_owned());
            1
        } else {
            let affected = head.bulk_transition(transition, now)?;
            if affected == 0 {
                return Ok((0, Vec::new(), head.pending_delete()));
            }
            if transition == TranscriptLifecycleTransition::DeleteRaw && head.pending_delete() != 0
            {
                let target = ReclaimTargetV1 {
                    append_pages: false,
                    key: key.clone(),
                    single_turn_seq: None,
                    total_chunks: 0,
                    next_chunk: 0,
                };
                records.push(CompactEspStore::put_json_serialized(
                    NS_TX_RECLAIM,
                    &format!("{}:{}", self.owner_key(), self.head_key(key)),
                    &target,
                )?);
            }
            usize::try_from(affected).map_err(|_| invalid())?
        };
        if let Some(swc) = self.build_swc_withdrawal_redo(key, transition, id, now)? {
            records.push(swc);
        }
        self.retract_compaction(key, affected_sequence, &mut records)?;
        self.save_head(&old, &mut head, &mut records)?;
        if transition == TranscriptLifecycleTransition::DeleteRaw {
            self.config.store.commit_reclamation(records)?;
        } else {
            self.config
                .store
                .commit_records("transcript-lifecycle", records, Vec::new())?;
        }
        Ok((count, affected, head.pending_delete().max(extra_pending)))
    }
    #[inline(never)]
    pub(super) fn reclaim_transcript_step(&self) -> Result<bool> {
        let _guard = self.config.store.transcript_guard()?;
        let Some((job, mut target)) = self
            .config
            .store
            .list_json_prefix::<ReclaimTargetV1>(
                NS_TX_RECLAIM,
                &format!("{}:", self.owner_key()),
                1,
            )?
            .pop()
        else {
            return Ok(false);
        };
        let mut records = Vec::new();
        if let Some(seq) = target.single_turn_seq {
            let hkey = self.head_key(&target.key);
            let end = target
                .next_chunk
                .saturating_add(MAX_RECLAIM_CHUNKS_PER_STEP)
                .min(target.total_chunks);
            for idx in target.next_chunk..end {
                records.push(CompactMutation::DeleteJson {
                    namespace: if target.append_pages {
                        open_delete::NS_APPEND_PAGES
                    } else {
                        NS_TX_ITEM
                    }
                    .into(),
                    key: item_chunk_key(&hkey, seq, idx),
                });
            }
            target.next_chunk = end;
            if target.next_chunk >= target.total_chunks {
                records.push(CompactMutation::DeleteJson {
                    namespace: NS_TX_RECLAIM.into(),
                    key: job,
                });
            } else {
                records.push(CompactEspStore::put_json_serialized(
                    NS_TX_RECLAIM,
                    &job,
                    &target,
                )?);
            }
            self.config.store.commit_reclamation(records)?;
            return Ok(true);
        }
        let key = target.key;
        let mut head = self.read_head(&key)?;
        if head.pending_delete() != 0 {
            let sequence = head.scrubbed_through + 1;
            let hkey = self.head_key(&key);
            let skey = self.seq_key(&key, sequence);
            let (chunk_count, has_obs) = self
                .load_stored_turn_raw_boxed(&skey, usize::MAX)?
                .map_or((0, false), |s| {
                    (
                        s.head.item_chunk_count,
                        s.head
                            .v32_ext
                            .as_deref()
                            .is_some_and(|e| e.has_execution_observation),
                    )
                });
            if head.scrubbed_through_chunk < chunk_count {
                let end = head
                    .scrubbed_through_chunk
                    .saturating_add(MAX_RECLAIM_CHUNKS_PER_STEP)
                    .min(chunk_count);
                for idx in head.scrubbed_through_chunk..end {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_TX_ITEM.into(),
                        key: item_chunk_key(&hkey, sequence, idx),
                    });
                }
                head.scrubbed_through_chunk = end;
            }
            if head.scrubbed_through_chunk >= chunk_count {
                if has_obs {
                    records.push(CompactMutation::DeleteJson {
                        namespace: NS_TX_OBS.into(),
                        key: skey.clone(),
                    });
                }
                let turn = self.read_sequence(&head, sequence)?;
                if turn.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    return Err(invalid());
                }
                self.materialize_turn(&head, &turn, &mut records)?;
                head.scrubbed_through = sequence;
                head.scrubbed_through_chunk = 0;
            }
            records.push(CompactEspStore::put_json_serialized(
                NS_TX_CONV, &hkey, &head,
            )?);
        }
        if head.pending_delete() == 0 {
            records.push(CompactMutation::DeleteJson {
                namespace: NS_TX_RECLAIM.into(),
                key: job,
            });
        }
        self.config.store.commit_reclamation(records)?;
        Ok(true)
    }
}
