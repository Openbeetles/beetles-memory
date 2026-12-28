//! Local, controller-mediated disclosure. Fact proposals store the nominated output, never the private source records.
//! Reconstruct the grant from sealed transitions, never from caller-supplied state.
use super::MemoryStoreHandle;
use crate::{Error, MemoryRuntime, ProfileId, Result};
use bm_core::memory::{
    authorization::*, ConversationKey, IngressKind, MemoryEvidenceAuthority, SubjectKind,
    TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnRecord,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod policy;
pub(crate) mod recall;
const MAX_SOURCES: usize = 8;

const STAGE: &str = "subject_publication";
const MAX_TARGETS: usize = 8;
pub(crate) const PREFIX: &str = "publication:";
pub(crate) const MAX_BYTES: usize = 16384;
fn denied() -> Error {
    Error::config_code(STAGE, "share_unavailable")
}
fn check(v: bool) -> Result<()> {
    v.then_some(()).ok_or_else(denied)
}
fn digest<T: Serialize>(item: &T) -> Result<String> {
    bm_core::compact_runtime::digest::digest_json_parts_hex(&[&"bm/transcript-publication/2", item])
        .map_err(|_| denied())
}
fn decide<T>(r: std::result::Result<T, DenyReason>) -> Result<T> {
    r.map_err(|_| denied())
}

pub struct ShareSource<'a> {
    pub runtime: &'a MemoryRuntime,
    pub conversation_id: &'a str,
    pub turn_id: &'a str,
    pub sequence: u64,
}

/// Host-authored immutable output for local recall. Only submit proposed
/// text and reasons already suitable for review by every controller.
pub struct ShareFactDraft<'a> {
    pub sources: &'a [ShareSource<'a>],
    pub text: &'a str,
    pub operation_id: &'a str,
    pub recipients: &'a [&'a MemoryRuntime],
    pub expires_at: u64,
    pub reason: &'a str,
}

pub struct ShareDraft<'a> {
    pub operation_id: &'a str,
    pub conversation_id: &'a str,
    pub turn_id: &'a str,
    pub sequence: u64,
    pub recipients: &'a [&'a MemoryRuntime],
    pub expires_at: u64,
    pub reason: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareRecipient {
    pub agent: SubjectRef,
    pub human: SubjectRef,
    pub channel: String,
    pub chat: String,
    pub conversation: String,
}
impl ShareRecipient {
    fn resolve(runtime: &MemoryRuntime, root: &SubjectAuthorityRoot) -> Result<Self> {
        let (stamp, _, _) = runtime.share_mount()?;
        check(stamp == root.digest)?;
        Self::from_mounted(runtime, root)
    }
    fn from_mounted(runtime: &MemoryRuntime, root: &SubjectAuthorityRoot) -> Result<Self> {
        check(runtime.capabilities().recall.visible && runtime.capabilities().inspection.visible)?;
        let scope = runtime.scoped_runtime();
        check(scope.relationship_scope.is_none())?;
        let resolve = |id: &str, kind| {
            check(root.registry.subject(id).is_some_and(|s| s.kind == kind))?;
            root.registry.active_ref(id).map_err(|_| denied())
        };
        let m = runtime.scope();
        Ok(Self {
            agent: resolve(&scope.mounted_subject_id, SubjectKind::AgentPersona)?,
            human: resolve(&scope.actor_subject_id, SubjectKind::HumanUser)?,
            channel: m.channel.clone(),
            chat: m.chat_id.clone(),
            conversation: m.conversation_id_or_chat_id().into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum ShareAction {
    Approve,
    Reject,
    Publish,
    Restrict(BTreeSet<ShareRecipient>),
    Revoke,
}
/// Only a trusted host authenticator may implement this synchronous port.
/// Authenticate the named human before presenting the exact local action.
/// Reject prohibited material (including credentials) and unauthenticated decisions.
pub trait ShareController {
    fn authenticate(&mut self, human: &SubjectRef) -> Result<()>;
    fn confirm(&mut self, review: ShareReview<'_>) -> Result<()>;
}
pub struct ShareReview<'a> {
    pub local_recall: bool,
    pub proposal_digest: &'a str,
    pub source: &'a ShareRecipient,
    pub recipients: &'a BTreeSet<ShareRecipient>,
    pub text: &'a str,
    pub reason: &'a str,
    pub expires_at: u64,
    pub action: &'a ShareAction,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareReceipt {
    pub id: String,
    pub proposal_digest: String,
    pub revision: String,
    pub state: PublicationState,
    pub generation: u64,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub(crate) sender: ShareRecipient,
    pub(crate) key: ConversationKey,
    pub(crate) turn_id: String,
    pub(crate) sequence: u64,
    source_digest: String,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub(crate) sources: Vec<Source>,
    pub(crate) fact: Option<String>,
    profile: ProfileId,
    stamp: ReadStamp,
    operation: String,
    targets: BTreeSet<ShareRecipient>,
    expires: u64,
    reason: String,
}
impl Intent {
    fn id(&self) -> Result<String> {
        digest(&(
            &self.stamp.space_id,
            self.stamp.store_incarnation,
            &self.sources.first().ok_or_else(denied)?.sender,
            &self.operation,
        ))
    }
    fn output<'a>(&'a self, turns: &'a [Box<TranscriptTurnRecord>]) -> Result<&'a str> {
        check(
            !self.sources.is_empty()
                && self.sources.len() <= MAX_SOURCES
                && turns.len() == self.sources.len(),
        )?;
        match &self.fact {
            Some(text) => {
                check(
                    !text.trim().is_empty()
                        && text.len() <= 2048
                        && bm_core::util::scrub_credentials(text) == *text
                        && bm_core::util::redact_sensitive_config_text(text) == *text,
                )?;
                Ok(text)
            }
            None => {
                check(turns.len() == 1)?;
                self.sources[0].body(&turns[0])
            }
        }
    }
}
impl Source {
    /// Controllers and grants retain the registered identities. Transcript rows
    /// instead carry the execution owners compiled from those exact instances.
    pub(crate) fn permits_source_scope(&self, scope: &bm_core::memory::PrivateFactScope) -> bool {
        let matches = |stored: &SubjectRef, registered: &SubjectRef| {
            stored.space_id == registered.space_id
                && stored.incarnation == registered.incarnation
                && stored.subject_id == registered.owner_component()
        };
        matches(scope.mounted(), &self.sender.agent)
            && matches(scope.actor(), &self.sender.human)
            && scope.relationship().is_none()
    }

    fn body<'a>(&self, t: &'a TranscriptTurnRecord) -> Result<&'a str> {
        let s = t.source_scope.as_deref().ok_or_else(denied)?;
        check(
            self.permits_source_scope(s)
                && s.permits_turn(t)
                && t.key == self.key
                && t.sequence == self.sequence
                && t.turn_id == self.turn_id
                && t.session_chat_id == self.sender.chat
                && t.lifecycle_state == TranscriptLifecycleState::Active
                && t.redaction_state == TranscriptRedactionState::RawAvailable
                && t.source.ingress == IngressKind::User
                && t.perception_source_uses.is_empty()
                && t.input_messages.len() == 1,
        )?;
        let msg = &t.input_messages[0];
        check(
            msg.role == "user"
                && msg.authority == MemoryEvidenceAuthority::UserAsserted
                && !msg.content.trim().is_empty()
                && bm_core::util::scrub_credentials(&msg.content) == msg.content
                && bm_core::util::redact_sensitive_config_text(&msg.content) == msg.content,
        )?;
        Ok(&msg.content)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Journal {
    pub(crate) intent: Intent,
    actions: Vec<(usize, ShareAction)>,
    pub(crate) seal: String,
}
impl Journal {
    /// Reserve space for a terminal transition, including the voter index,
    /// even after a long sequence of progressively smaller audiences.
    pub(crate) fn max_bytes(&self) -> usize {
        match self.actions.last() {
            Some((_, ShareAction::Revoke | ShareAction::Reject)) => MAX_BYTES,
            _ => MAX_BYTES - 32,
        }
    }

    pub(crate) fn recall_recipients(&self) -> Option<&BTreeSet<ShareRecipient>> {
        self.intent.fact.as_ref()?;
        match &self.actions.last()?.1 {
            ShareAction::Publish => Some(&self.intent.targets),
            ShareAction::Restrict(set) => Some(set),
            _ => None,
        }
    }
    pub(crate) fn recall_text(
        &self,
        turns: &[Box<TranscriptTurnRecord>],
        now: u64,
        reader: &ShareRecipient,
    ) -> Result<&str> {
        check(now > 0 && self.recall_recipients().is_some_and(|r| r.contains(reader)))?;
        self.replay(turns, now, Some(reader))?;
        self.intent.fact.as_deref().ok_or_else(denied)
    }
    fn fingerprint(&self) -> Result<String> {
        digest(&(&self.intent, &self.actions))
    }
    pub(crate) fn validate(&self, key: &str) -> Result<()> {
        check(
            self.actions.len() <= MAX_TARGETS + MAX_SOURCES + 2
                && (1..=MAX_SOURCES).contains(&self.intent.sources.len())
                && self.intent.targets.len() <= MAX_TARGETS
                && self.seal == self.fingerprint()?
                && key == format!("{PREFIX}{}", self.intent.id()?),
        )
    }
    fn receipt(&self, state: &Publication) -> Result<ShareReceipt> {
        Ok(ShareReceipt {
            id: self.intent.id()?,
            proposal_digest: state.digest().into(),
            revision: self.seal.clone(),
            state: state.state(),
            generation: state.generation(),
        })
    }
    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn transition_count(&self) -> usize {
        self.actions.len()
    }

    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn memory_space_id(&self) -> &str {
        &self.intent.stamp.space_id
    }

    #[cfg(feature = "target-esp")]
    pub(crate) fn event(&self, now: u64) -> crate::storage::types::MemoryStoreEvent {
        use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope};
        MemoryStoreEvent::new(
            format!("publication:{}", self.seal),
            MemoryStoreEventKind::MemoryPolicy,
            StoreEventScope::system("subject_publication")
                .with_memory_space(self.intent.stamp.space_id.clone()),
            now,
        )
        .with_content_hash(self.seal.clone())
        .with_payload("transition", self.actions.len().to_string())
    }
}

impl MemoryStoreHandle {
    pub fn share_recipient(&self, runtime: &MemoryRuntime) -> Result<ShareRecipient> {
        ShareRecipient::resolve(runtime, &self.share_root(runtime)?)
    }
    fn share_root(&self, runtime: &MemoryRuntime) -> Result<SubjectAuthorityRoot> {
        let root = self
            .subject_authority_root(runtime.memory_space_id())?
            .ok_or_else(denied)?;
        check(root.digest == runtime.share_mount()?.0)?;
        Ok(root)
    }
    /// Bind a single human-authored message to exact recipient mounts. No future members.
    pub fn propose_share(
        &self,
        source: &MemoryRuntime,
        draft: ShareDraft<'_>,
    ) -> Result<ShareReceipt> {
        self.propose_output(
            ShareFactDraft {
                sources: &[ShareSource {
                    runtime: source,
                    conversation_id: draft.conversation_id,
                    turn_id: draft.turn_id,
                    sequence: draft.sequence,
                }],
                operation_id: draft.operation_id,
                recipients: draft.recipients,
                reason: draft.reason,
                text: "",
                expires_at: draft.expires_at,
            },
            false,
        )
    }
    pub fn propose_shared_fact(&self, draft: ShareFactDraft<'_>) -> Result<ShareReceipt> {
        self.propose_output(draft, true)
    }
    fn propose_output(
        &self,
        draft: ShareFactDraft<'_>,
        local_recall: bool,
    ) -> Result<ShareReceipt> {
        check(
            (1..=MAX_SOURCES).contains(&draft.sources.len())
                && (1..=MAX_TARGETS).contains(&draft.recipients.len())
                && draft.reason.len() <= 256
                && bm_core::util::scrub_credentials(draft.reason) == draft.reason
                && bm_core::util::redact_sensitive_config_text(draft.reason) == draft.reason
                && draft.text.len() <= 2048
                && draft.operation_id.len() <= 128,
        )?;
        let source = draft.sources[0].runtime;
        let root = self.share_root(source)?;
        let (_, profile, now) = source.share_mount()?;
        check(now > 0 && draft.expires_at > now)?;
        let mut sources = Vec::new();
        let mut turn = Vec::new();
        for spec in draft.sources {
            let r = spec.runtime;
            check(
                r.capabilities().write.visible
                    && r.capabilities().transcript_replay.visible
                    && r.share_mount()?.1 == profile
                    && r.scope()
                        .conversation_id
                        .as_deref()
                        .is_none_or(|id| id == spec.conversation_id),
            )?;
            let mut sender = ShareRecipient::resolve(r, &root)?;
            sender.conversation = spec.conversation_id.into();
            let mut input = Source {
                sender,
                key: ConversationKey::new(
                    r.memory_space_id(),
                    &r.scope().channel,
                    spec.conversation_id,
                )?,
                sequence: spec.sequence,
                turn_id: spec.turn_id.into(),
                source_digest: String::new(),
            };
            let record = self.inner.share_source(&input)?;
            input.source_digest = digest(record.as_ref())?;
            check(!sources.contains(&input))?;
            sources.push(input);
            turn.push(record);
        }
        let i = Intent {
            sources,
            fact: local_recall.then(|| draft.text.to_owned()),
            profile,
            stamp: root.read_stamp(),
            operation: draft.operation_id.into(),
            targets: draft
                .recipients
                .iter()
                .map(|r| ShareRecipient::resolve(r, &root))
                .collect::<Result<_>>()?,
            expires: draft.expires_at,
            reason: draft.reason.into(),
        };
        check(i.targets.len() == draft.recipients.len())?;
        let key = format!("{PREFIX}{}", i.id()?);
        if let Some(old) = self.inner.share_journal(&key)? {
            check(old.intent == i)?;
            return old.receipt(&*old.replay(&turn, now, None)?);
        }
        let mut journal = Journal {
            intent: i,
            actions: vec![],
            seal: String::new(),
        };
        journal.seal = journal.fingerprint()?;
        let state = journal.replay(&turn, now, None)?;
        self.inner
            .commit_share(&root, &key, None, &journal, &turn, now)?;
        journal.receipt(&state)
    }
    /// Local authentication and confirmation happen outside Store locks. The exact
    /// reviewed source, authority root and journal are compared again at commit.
    pub fn decide_share(
        &self,
        source: &MemoryRuntime,
        expected: &ShareReceipt,
        action: ShareAction,
        controller: &mut dyn ShareController,
    ) -> Result<ShareReceipt> {
        check(
            source.capabilities().write.visible && source.capabilities().transcript_replay.visible,
        )?;
        let root = self.share_root(source)?;
        let key = share_key(&expected.id)?;
        let old = self.inner.share_journal(&key)?.ok_or_else(denied)?;
        let i = &old.intent;
        check(i.stamp == root.read_stamp())?;
        let mut sender = ShareRecipient::resolve(source, &root)?;
        let index = i
            .sources
            .iter()
            .position(|input| {
                if source.scope().conversation_id.is_none() {
                    sender.conversation = input.key.conversation_id.clone();
                }
                sender == input.sender
            })
            .ok_or_else(denied)?;
        controller.authenticate(&sender.human)?;
        let turn = i
            .sources
            .iter()
            .map(|s| self.inner.share_source(s))
            .collect::<Result<Vec<_>>>()?;
        let (_, profile, now) = source.share_mount()?;
        check(now > 0 && profile == i.profile)?;
        let before = old.replay(&turn, now, None)?;
        let receipt = old.receipt(&before)?;
        if old
            .actions
            .last()
            .is_some_and(|(v, a)| *v == index && a == &action)
        {
            let mut prior = old.clone();
            prior.actions.pop();
            prior.seal = prior.fingerprint()?;
            check(
                expected == &receipt
                    || expected == &prior.receipt(&*prior.replay(&turn, now, None)?)?,
            )?;
            return Ok(receipt);
        }
        check(expected == &receipt)?;
        let mut next = old.clone();
        next.actions.push((index, action.clone()));
        next.seal = next.fingerprint()?;
        let state = next.replay(&turn, now, None)?;
        self.inner.verify_share_read(&root, &key, &old, &turn)?;
        controller.confirm(ShareReview {
            proposal_digest: before.digest(),
            source: &sender,
            recipients: &i.targets,
            local_recall: i.fact.is_some(),
            text: i.output(&turn)?,
            reason: &i.reason,
            expires_at: i.expires,
            action: &action,
        })?;
        let (_, _, commit_time) = source.share_mount()?;
        check(commit_time >= now && commit_time < i.expires)?;
        self.inner
            .commit_share(&root, &key, Some(&old), &next, &turn, commit_time)?;
        next.receipt(&state)
    }
    /// A local read only. Never exposes citations, controller identity or the journal.
    pub fn read_shared_message(&self, recipient: &MemoryRuntime, id: &str) -> Result<String> {
        let root = self.share_root(recipient)?;
        let reader = ShareRecipient::resolve(recipient, &root)?;
        let key = share_key(id)?;
        let journal = self.inner.share_journal(&key)?.ok_or_else(denied)?;
        let i = &journal.intent;
        check(i.stamp == root.read_stamp() && i.targets.contains(&reader))?;
        let turn = i
            .sources
            .iter()
            .map(|s| self.inner.share_source(s))
            .collect::<Result<Vec<_>>>()?;
        let (_, _, now) = recipient.share_mount()?;
        check(now > 0)?;
        journal.replay(&turn, now, Some(&reader))?;
        let text = i.output(&turn)?.to_owned();
        self.inner.verify_share_read(&root, &key, &journal, &turn)?;
        let (_, _, end) = recipient.share_mount()?;
        check(end >= now && end < i.expires)?;
        Ok(text)
    }
}
fn share_key(id: &str) -> Result<String> {
    check(id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()))?;
    Ok(format!("{PREFIX}{id}"))
}
