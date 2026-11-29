//! Subject-owned, relationship-gated recent episodic continuity ring (`Store v21`).
//!
//! Bridges the temporal gap between single-conversation `TranscriptTurn` windows and
//! slow asynchronous `LongTermMemory` consolidation without LLM latency, while strictly
//! enforcing multi-subject relationship isolation and `Mask`/`DeleteRaw` withdrawal.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::util::truncate_content_to_max;

use super::{
    relationship_scope_id, CanonicalTurnDelta, ConversationKey, MemoryTurnDeliveryStatus,
    RelationshipScope,
};

pub const SUBJECT_WORKING_CONTINUITY_NAMESPACE: &str = "subject_working_continuity";
pub const SUBJECT_WORKING_CONTINUITY_SCHEMA_VERSION: u32 = 1;
pub const MAX_WORKING_CONTINUITY_PULSES_ESP: usize = 8;
pub const MAX_WORKING_CONTINUITY_PULSES_HOST: usize = 16;
const MAX_PULSE_GIST_CHARS: usize = 140;

pub fn subject_working_continuity_key(memory_space_id: &str, mounted_subject_id: &str) -> String {
    format!("swc:{memory_space_id}:{mounted_subject_id}")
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubjectWorkingContinuityV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub updated_at: u64,
    pub pulses: Vec<EpisodicContinuityPulseV1>,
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
            || self.pulses.len() > MAX_WORKING_CONTINUITY_PULSES_HOST
        {
            return Err(Error::config(
                "subject_working_continuity",
                "working continuity document violates schema or capacity contract",
            ));
        }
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
        }
        Ok(())
    }

    pub fn record_pulse(&mut self, pulse: EpisodicContinuityPulseV1, max_pulses: usize) {
        let cap = max_pulses.clamp(1, MAX_WORKING_CONTINUITY_PULSES_HOST);
        self.pulses.retain(|existing| {
            !(existing.source_channel_id == pulse.source_channel_id
                && existing.source_conversation_id == pulse.source_conversation_id
                && existing.source_turn_id == pulse.source_turn_id)
        });
        self.updated_at = self.updated_at.max(pulse.observed_at);
        self.pulses.push(pulse);
        while self.pulses.len() > cap {
            self.pulses.remove(0);
        }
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
            let line = if p.outcome_or_commitment.is_empty() {
                format!("- ({}) {}\n", p.source_channel_id, p.situation_gist)
            } else {
                format!(
                    "- ({}) {} -> {}\n",
                    p.source_channel_id, p.situation_gist, p.outcome_or_commitment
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
) -> Option<EpisodicContinuityPulseV1> {
    if !matches!(
        delta.delivery_status,
        MemoryTurnDeliveryStatus::Delivered | MemoryTurnDeliveryStatus::IncompleteStream
    ) {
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
    let reply_parts: Vec<&str> = delta
        .assistant_messages
        .iter()
        .map(|m| m.message.content.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let situation_gist = compact_single_line(&user_parts.join(" "), MAX_PULSE_GIST_CHARS);
    if situation_gist.is_empty() {
        return None;
    }
    let outcome_or_commitment = compact_single_line(&reply_parts.join(" "), MAX_PULSE_GIST_CHARS);
    Some(EpisodicContinuityPulseV1 {
        pulse_id: format!(
            "ep:{}:{}:{}",
            key.channel_id, key.conversation_id, delta.turn_id
        ),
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
