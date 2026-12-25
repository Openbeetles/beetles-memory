//! Subject-owned, relationship-gated recent episodic continuity ring (`Store v21`).
//!
//! Bridges the temporal gap between single-conversation `TranscriptTurn` windows and
//! slow asynchronous `LongTermMemory` consolidation without LLM latency, while strictly
//! enforcing multi-subject relationship isolation and `Mask`/`DeleteRaw` withdrawal.

use crate::compact_runtime::digest::DeterministicSha256;
use crate::compact_runtime::CompactSortExt;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::util::truncate_content_to_max;

use super::{
    relationship_scope_id, CanonicalTurnDelta, ConversationKey, IngressKind,
    MemoryTurnDeliveryStatus, RelationshipScope,
};

pub const SUBJECT_WORKING_CONTINUITY_NAMESPACE: &str = "subject_working_continuity";
pub const SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION: u32 = 2;
pub const MAX_WORKING_CONTINUITY_PULSES_ESP: usize = 8;
pub const MAX_WORKING_CONTINUITY_PULSES_HOST: usize = 16;
pub const MAX_WORKING_CONTINUITY_SYSTEM_PULSES_ESP: usize = 3;
pub const MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST: usize = 6;
const MAX_PULSE_GIST_CHARS: usize = 140;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityPulseKind {
    UserExchange,
    SystemEvent,
}

pub fn subject_working_continuity_key(memory_space_id: &str, mounted_subject_id: &str) -> String {
    format!(
        "swc:{}:{memory_space_id}:{mounted_subject_id}",
        memory_space_id.len()
    )
}

fn pulse_id(key: &ConversationKey, turn_id: &str) -> String {
    format!(
        "ep:{}:{}:{}:{}:{turn_id}",
        key.channel_id.len(),
        key.channel_id,
        key.conversation_id.len(),
        key.conversation_id,
    )
}

/// Resolves an explicit multi-subject relationship edge while collapsing single-agent
/// conversation-local placeholder IDs (`rel:{subject}:{channel}:{chat}`) to `None` so
/// the same owner's turns bridge seamlessly across channels without leaking across
/// distinct external relationships.
pub fn effective_continuity_relationship_id<'a>(
    mounted_subject_id: &str,
    channel: &str,
    chat_id: &str,
    scoped: Option<&'a RelationshipScope>,
) -> Option<&'a str> {
    let rel = scoped?.relationship_id.as_str();
    let auto_local = relationship_scope_id(mounted_subject_id, channel, chat_id);
    (rel != auto_local).then_some(rel)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EpisodicContinuityPulseV1 {
    pub pulse_id: String,
    pub kind: ContinuityPulseKind,
    pub source_channel_id: String,
    pub source_conversation_id: String,
    pub source_turn_id: String,
    pub source_sequence: u64,
    pub actor_speaker_id: Option<String>,
    pub relationship_id: Option<String>,
    pub observed_at: u64,
    pub situation_gist: String,
    pub outcome_or_commitment: String,
}

impl EpisodicContinuityPulseV1 {
    pub fn permits_disclosure_to(
        &self,
        active_actor_speaker_id: Option<&str>,
        active_relationship_id: Option<&str>,
        runtime_private_allowed: bool,
    ) -> bool {
        if !runtime_private_allowed {
            return false;
        }
        match self.kind {
            ContinuityPulseKind::SystemEvent => {
                self.relationship_id.is_none() && active_relationship_id.is_none()
            }
            ContinuityPulseKind::UserExchange => {
                if self.relationship_id.as_deref() != active_relationship_id {
                    return false;
                }
                match (self.actor_speaker_id.as_deref(), active_actor_speaker_id) {
                    (Some(pa), Some(ca)) => pa == ca,
                    (Some(pa), None) => pa == "user" || active_relationship_id.is_some(),
                    (None, _) => false,
                }
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubjectWorkingContinuityV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub updated_at: u64,
    pub pulses: Vec<EpisodicContinuityPulseV1>,
}

/// Transient identity of the visible system events at the latest observed
/// second. This is a change detector, never a delivery or ordering receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SystemEventWatermark {
    pub observed_at: u64,
    source_set: u64,
}

impl SystemEventWatermark {
    pub(crate) fn source_set(&self) -> u64 {
        self.source_set
    }
}

impl SubjectWorkingContinuityV1 {
    pub fn new(memory_space_id: impl Into<String>, mounted_subject_id: impl Into<String>) -> Self {
        Self {
            schema_version: SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION,
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: mounted_subject_id.into(),
            updated_at: 0,
            pulses: Vec::new(),
        }
    }

    pub fn validate_contract(&self) -> Result<()> {
        if self.schema_version != SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION
            || self.memory_space_id.trim().is_empty()
            || self.mounted_subject_id.trim().is_empty()
        {
            return Err(Error::config(
                "subject_working_continuity",
                "working continuity document violates schema or capacity contract",
            ));
        }
        let mut user_count = 0usize;
        let mut system_count = 0usize;
        for p in &self.pulses {
            if p.pulse_id.trim().is_empty()
                || p.source_turn_id.trim().is_empty()
                || p.source_conversation_id.trim().is_empty()
                || p.source_channel_id.trim().is_empty()
            {
                return Err(Error::config(
                    "subject_working_continuity",
                    "episodic pulse is missing canonical source identity",
                ));
            }
            match p.kind {
                ContinuityPulseKind::UserExchange => user_count += 1,
                ContinuityPulseKind::SystemEvent => {
                    if p.relationship_id.is_some() || p.actor_speaker_id.is_some() {
                        return Err(Error::config(
                            "subject_working_continuity",
                            "system continuity pulse must not carry actor or relationship scope",
                        ));
                    }
                    system_count += 1;
                }
            }
        }
        if user_count > MAX_WORKING_CONTINUITY_PULSES_HOST
            || system_count > MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST
        {
            return Err(Error::config(
                "subject_working_continuity",
                "working continuity document violates schema or capacity contract",
            ));
        }
        Ok(())
    }

    pub fn record_pulse(
        &mut self,
        pulse: EpisodicContinuityPulseV1,
        max_user_pulses: usize,
        max_system_pulses: usize,
    ) {
        let same_turn = |existing: &EpisodicContinuityPulseV1| {
            existing.source_channel_id == pulse.source_channel_id
                && existing.source_conversation_id == pulse.source_conversation_id
                && existing.source_turn_id == pulse.source_turn_id
        };
        // A retry of a canonical System turn must not advance the clock or
        // reorder the bounded ring and evict a different event.
        if pulse.kind == ContinuityPulseKind::SystemEvent
            && self.pulses.iter().any(|existing| {
                same_turn(existing)
                    && existing.kind == pulse.kind
                    && existing.source_sequence == pulse.source_sequence
            })
        {
            return;
        }
        self.pulses.retain(|existing| !same_turn(existing));
        self.updated_at = self.updated_at.max(pulse.observed_at);
        let kind = pulse.kind;
        self.pulses.push(pulse);
        let cap = match kind {
            ContinuityPulseKind::UserExchange => {
                max_user_pulses.clamp(1, MAX_WORKING_CONTINUITY_PULSES_HOST)
            }
            ContinuityPulseKind::SystemEvent => {
                max_system_pulses.clamp(1, MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST)
            }
        };
        while self.pulses.iter().filter(|p| p.kind == kind).count() > cap {
            if let Some(idx) = self.pulses.iter().position(|p| p.kind == kind) {
                self.pulses.remove(idx);
            }
        }
    }

    /// Call only on the source- and relationship-filtered working set.
    pub fn latest_system_event_watermark(&self, now_secs: u64) -> Option<SystemEventWatermark> {
        let visible = self.pulses.iter().filter(|p| {
            p.kind == ContinuityPulseKind::SystemEvent
                && p.observed_at > 0
                && p.observed_at <= now_secs
        });
        let observed_at = visible.clone().map(|p| p.observed_at).max()?;
        // Sequences are conversation-local. A lexicographic maximum would
        // lose an out-of-order arrival in the same second. The ring limits
        // this collection to at most six system references.
        let mut sources = visible
            .filter(|p| p.observed_at == observed_at)
            .map(|p| {
                (
                    p.source_channel_id.as_str(),
                    p.source_conversation_id.as_str(),
                    p.source_sequence,
                    p.source_turn_id.as_str(),
                )
            })
            .collect::<Vec<_>>();
        sources.compact_sort();
        sources.dedup();
        let mut hasher = DeterministicSha256::with_domain("system_event_watermark_v1");
        hasher.write_str(&self.memory_space_id);
        hasher.write_str(&self.mounted_subject_id);
        hasher.write_usize(sources.len());
        for (channel_id, conversation_id, sequence, turn_id) in sources {
            hasher.write_str(channel_id);
            hasher.write_str(conversation_id);
            hasher.write_u64(sequence);
            hasher.write_str(turn_id);
        }
        Some(SystemEventWatermark {
            observed_at,
            source_set: hasher.finish_u64(),
        })
    }

    pub fn withdraw_turns(&mut self, targets: &[(&str, &str, &str)], now_secs: u64) -> bool {
        let before = self.pulses.len();
        self.pulses.retain(|p| {
            !targets.iter().any(|(ch, conv, tid)| {
                p.source_channel_id == *ch
                    && p.source_conversation_id == *conv
                    && p.source_turn_id == *tid
            })
        });
        let changed = self.pulses.len() != before;
        if changed {
            self.updated_at = self.updated_at.max(now_secs);
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_continuity_prose(
        &self,
        current_channel: &str,
        current_conversation_id: &str,
        include_same_conversation: bool,
        active_actor_speaker_id: Option<&str>,
        active_relationship_id: Option<&str>,
        runtime_private_allowed: bool,
        max_pulses: usize,
        max_chars: usize,
    ) -> Option<String> {
        if max_pulses == 0 || max_chars < 32 {
            return None;
        }
        let selected: Vec<&EpisodicContinuityPulseV1> = self
            .pulses
            .iter()
            .rev()
            .filter(|p| {
                (include_same_conversation
                    || p.source_conversation_id != current_conversation_id
                    || p.source_channel_id != current_channel)
                    && p.permits_disclosure_to(
                        active_actor_speaker_id,
                        active_relationship_id,
                        runtime_private_allowed,
                    )
            })
            .take(max_pulses)
            .collect();
        if selected.is_empty() {
            return None;
        }
        let mut out = String::new();
        out.push_str("Recent threads I carry across our ongoing exchanges:\n");
        for p in selected.into_iter().rev() {
            let channel_label = match p.kind {
                ContinuityPulseKind::UserExchange => {
                    std::borrow::Cow::Borrowed(p.source_channel_id.as_str())
                }
                ContinuityPulseKind::SystemEvent => {
                    std::borrow::Cow::Owned(format!("{} [system]", p.source_channel_id))
                }
            };
            let line = if p.outcome_or_commitment.is_empty() {
                format!("- ({}) {}\n", channel_label, p.situation_gist)
            } else {
                format!(
                    "- ({}) {} -> {}\n",
                    channel_label, p.situation_gist, p.outcome_or_commitment
                )
            };
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        let trimmed = out.trim_end();
        (trimmed.contains("\n- ")).then(|| trimmed.to_owned())
    }
}

pub fn distill_episodic_pulse_from_turn(
    key: &ConversationKey,
    delta: &CanonicalTurnDelta,
    sequence: u64,
    mounted_relationship_id: Option<&str>,
    now_secs: u64,
    controls: super::authorization::LearningControls,
) -> Option<EpisodicContinuityPulseV1> {
    if !matches!(
        delta.delivery_status,
        MemoryTurnDeliveryStatus::Delivered | MemoryTurnDeliveryStatus::IncompleteStream
    ) {
        return None;
    }
    let reply_parts: Vec<&str> = delta
        .assistant_messages
        .iter()
        .map(|m| m.message.content.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if delta.source.ingress == IngressKind::System {
        if key.channel_id == "cron" || delta.source.channel == "cron" {
            return None;
        }
        let sys_parts: Vec<&str> = delta
            .input_messages
            .iter()
            .filter(|msg| {
                (msg.role.eq_ignore_ascii_case("system") || msg.role.eq_ignore_ascii_case("user"))
                    && !msg.content.trim().is_empty()
            })
            .map(|msg| msg.content.trim())
            .collect();
        let (situation_gist, outcome_or_commitment) = if !sys_parts.is_empty() {
            (
                compact_single_line(&sys_parts.join(" "), MAX_PULSE_GIST_CHARS),
                compact_single_line(&reply_parts.join(" "), MAX_PULSE_GIST_CHARS),
            )
        } else {
            (
                compact_single_line(&reply_parts.join(" "), MAX_PULSE_GIST_CHARS),
                String::new(),
            )
        };
        if situation_gist.is_empty() {
            return None;
        }
        return Some(EpisodicContinuityPulseV1 {
            pulse_id: pulse_id(key, &delta.turn_id),
            kind: ContinuityPulseKind::SystemEvent,
            source_channel_id: key.channel_id.clone(),
            source_conversation_id: key.conversation_id.clone(),
            source_turn_id: delta.turn_id.clone(),
            source_sequence: sequence,
            actor_speaker_id: None,
            relationship_id: None,
            observed_at: now_secs.max(1),
            situation_gist,
            outcome_or_commitment,
        });
    }
    // A chat-local transcript must never enter the cross-chat ring while frozen.
    if !controls.learn_facts || !controls.grow_persona {
        return None;
    }
    let mut speaker: Option<&str> = None;
    let mut multi_speaker = false;
    let mut user_parts = Vec::new();
    for msg in &delta.input_messages {
        if msg.role.eq_ignore_ascii_case("user") && !msg.content.trim().is_empty() {
            let spk = msg.speaker_id.trim();
            if !spk.is_empty() {
                match speaker {
                    None => speaker = Some(spk),
                    Some(prev) if prev != spk => multi_speaker = true,
                    _ => {}
                }
            }
            user_parts.push(msg.content.trim());
        }
    }
    if user_parts.is_empty() {
        return None;
    }
    let situation_gist = compact_single_line(&user_parts.join(" "), MAX_PULSE_GIST_CHARS);
    if situation_gist.is_empty() {
        return None;
    }
    let outcome_or_commitment = compact_single_line(&reply_parts.join(" "), MAX_PULSE_GIST_CHARS);
    Some(EpisodicContinuityPulseV1 {
        pulse_id: pulse_id(key, &delta.turn_id),
        kind: ContinuityPulseKind::UserExchange,
        source_channel_id: key.channel_id.clone(),
        source_conversation_id: key.conversation_id.clone(),
        source_turn_id: delta.turn_id.clone(),
        source_sequence: sequence,
        actor_speaker_id: if multi_speaker {
            None
        } else {
            speaker.map(str::to_owned)
        },
        relationship_id: mounted_relationship_id.map(str::to_owned),
        observed_at: now_secs.max(1),
        situation_gist,
        outcome_or_commitment,
    })
}

fn compact_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_content_to_max(&collapsed, max_chars).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{
        ConversationScope, MemoryEvidenceAuthority, MemoryTurnProtocol, MemoryTurnSource,
        TranscriptAssistantMessage, TranscriptInputMessage,
    };

    #[test]
    fn continuity_keys_keep_colons_inside_their_original_component() {
        assert_ne!(
            subject_working_continuity_key("space:a", "b"),
            subject_working_continuity_key("space", "a:b")
        );
        let a = ConversationKey::new("space", "cli", "a:b").unwrap();
        let b = ConversationKey::new("space", "cli", "a").unwrap();
        assert_ne!(pulse_id(&a, "c"), pulse_id(&b, "b:c"));
    }

    fn sample_delta(
        turn_id: &str,
        ingress: IngressKind,
        channel: &str,
        role: &str,
        input: &str,
        reply: &str,
    ) -> CanonicalTurnDelta {
        CanonicalTurnDelta {
            turn_id: turn_id.to_owned(),
            conversation: ConversationScope {
                channel: channel.to_owned(),
                chat_id: "c1".to_owned(),
                conversation_id: Some("c1".to_owned()),
            },
            subject: "agent:test".to_owned(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress,
                channel: channel.to_owned(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: if input.is_empty() {
                Vec::new()
            } else {
                vec![TranscriptInputMessage::new(
                    role,
                    input,
                    if ingress == IngressKind::User {
                        MemoryEvidenceAuthority::UserAsserted
                    } else {
                        MemoryEvidenceAuthority::RuntimeObservation
                    },
                )]
            },
            assistant_messages: if reply.is_empty() {
                Vec::new()
            } else {
                vec![TranscriptAssistantMessage::complete(
                    TranscriptInputMessage::assistant(reply),
                )]
            },
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        }
    }

    #[test]
    fn system_event_distills_isolates_quota_gates_disclosure_and_rejects_cron() {
        let cron_key = ConversationKey::new("space", "cron", "c1").unwrap();
        let cron_delta = sample_delta(
            "t-cron",
            IngressKind::System,
            "cron",
            "system",
            "tick",
            "ok",
        );
        let controls = crate::memory::authorization::LearningControls::STANDARD;
        assert!(
            distill_episodic_pulse_from_turn(&cron_key, &cron_delta, 1, None, 10, controls)
                .is_none()
        );

        let sys_key = ConversationKey::new("space", "daemon", "c1").unwrap();
        let sys_delta = sample_delta(
            "t-sys-1",
            IngressKind::System,
            "daemon",
            "system",
            "service crashed",
            "restarted cleanly",
        );
        let sys_pulse = distill_episodic_pulse_from_turn(
            &sys_key,
            &sys_delta,
            2,
            Some("rel:ext"),
            20,
            controls,
        )
        .expect("system event pulse");
        assert_eq!(sys_pulse.kind, ContinuityPulseKind::SystemEvent);
        assert_eq!(sys_pulse.actor_speaker_id, None);
        assert_eq!(sys_pulse.relationship_id, None);
        assert!(sys_pulse.permits_disclosure_to(Some("owner"), None, true));
        assert!(!sys_pulse.permits_disclosure_to(Some("other"), Some("rel:ext"), true));
        assert!(!sys_pulse.permits_disclosure_to(Some("owner"), None, false));

        let user_key = ConversationKey::new("space", "desktop", "c1").unwrap();
        let mut swc = SubjectWorkingContinuityV1::new("space", "agent:test");
        let user_delta = sample_delta(
            "t-user-1",
            IngressKind::User,
            "desktop",
            "user",
            "how is the box?",
            "all good",
        );
        let user_pulse =
            distill_episodic_pulse_from_turn(&user_key, &user_delta, 1, None, 15, controls)
                .unwrap();
        swc.record_pulse(
            user_pulse,
            MAX_WORKING_CONTINUITY_PULSES_HOST,
            MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST,
        );
        for i in 0..8 {
            let d = sample_delta(
                &format!("t-sys-{i}"),
                IngressKind::System,
                "daemon",
                "system",
                &format!("event {i}"),
                "recovered",
            );
            let p = distill_episodic_pulse_from_turn(
                &sys_key,
                &d,
                (i + 2) as u64,
                None,
                30 + i as u64,
                controls,
            )
            .unwrap();
            swc.record_pulse(
                p,
                MAX_WORKING_CONTINUITY_PULSES_HOST,
                MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST,
            );
        }
        swc.validate_contract().unwrap();
        let user_count = swc
            .pulses
            .iter()
            .filter(|p| p.kind == ContinuityPulseKind::UserExchange)
            .count();
        let sys_count = swc
            .pulses
            .iter()
            .filter(|p| p.kind == ContinuityPulseKind::SystemEvent)
            .count();
        assert_eq!(user_count, 1);
        assert_eq!(sys_count, MAX_WORKING_CONTINUITY_SYSTEM_PULSES_HOST);
        assert_eq!(
            swc.latest_system_event_watermark(37).unwrap().observed_at,
            37
        );

        let rendered = swc
            .render_continuity_prose("wechat", "w1", false, None, None, true, 8, 960)
            .unwrap();
        assert!(rendered.contains("(daemon [system]) event 7 -> recovered"));
        assert!(rendered.contains("(desktop) how is the box? -> all good"));
        assert!(swc
            .render_continuity_prose("wechat", "w1", false, None, Some("rel:ext"), true, 8, 960)
            .is_none());

        let mut old_schema = swc.clone();
        old_schema.schema_version = 1;
        assert!(old_schema.validate_contract().is_err());
    }
}
