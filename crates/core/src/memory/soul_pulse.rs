//! `SoulPulseV1` 三级演化节拍引擎（SPEH1）。
//!
//! - **L0 零网络确定性脉搏**：每轮必跑（0 外部网络开销），更新连续性计数并检测情感/关系/边界/冲突信号。
//! - **L1 稀疏单次合并 LLM 脉冲**：命中明显信号或每满 `ESP_L1_PULSE_TURN_INTERVAL`（4 轮）实质对话触发。
//! - **L2 宪法深审**：仅在 `OperatorRequested` / `IdleTick` / 显式边界与修正压力达阈值时触发。

use serde::{Deserialize, Serialize};

use super::self_runtime::{SelfRuntimeJobPayload, SelfRuntimeTrigger};
use super::soul_aggregates::SoulPulseStateV1;
use super::{
    CoreRevisionLedger, MemorySystemKind, RecentPersonaEvidence, ScopedRecordStore, SelfContinuity,
};

pub const ESP_L1_PULSE_TURN_INTERVAL: u32 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoulPulseSignalAssessmentV1 {
    pub is_substantive_turn: bool,
    pub has_affective_or_relational_signal: bool,
    pub has_boundary_or_conflict_signal: bool,
    pub has_constitutional_correction_pressure: bool,
}

impl SoulPulseSignalAssessmentV1 {
    pub fn has_immediate_l1_signal(self) -> bool {
        self.has_affective_or_relational_signal
            || self.has_boundary_or_conflict_signal
            || self.has_constitutional_correction_pressure
    }
}

/// 单次合并 JSON 脉冲可选内联载荷（宿主在 1 次 LLM 调用内即可同时更新多层内在状态）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulPulseL1InlinePatchV1 {
    #[serde(default)]
    pub inner_mood: Option<String>,
    #[serde(default)]
    pub continuity_bridge: Option<String>,
    #[serde(default)]
    pub outer_voice_tone: Option<String>,
}

pub fn assess_soul_pulse_signals(
    payload: &SelfRuntimeJobPayload,
    boundary_flush: bool,
    recent_persona: Option<&RecentPersonaEvidence>,
    subject_persona: Option<&RecentPersonaEvidence>,
    ledger: Option<&CoreRevisionLedger>,
) -> SoulPulseSignalAssessmentV1 {
    let user_trimmed = payload.user_content.trim();
    let reply_trimmed = payload.reply_content.trim();
    let is_substantive_turn = payload.trigger == SelfRuntimeTrigger::PostReply
        && (!user_trimmed.is_empty() || !reply_trimmed.is_empty());

    let text_has_signal = contains_soul_signal_keywords(user_trimmed);
    let persona_growth = subject_persona
        .is_some_and(RecentPersonaEvidence::has_promotable_growth_signals)
        || recent_persona.is_some_and(RecentPersonaEvidence::has_promotable_growth_signals);
    let persona_conflict = subject_persona.is_some_and(|e| e.counterevidence_turns > 0)
        || recent_persona.is_some_and(|e| e.counterevidence_turns > 0);
    let correction_pressure = ledger
        .map(|l| super::correction_pressure(l) >= 2)
        .unwrap_or(false);

    SoulPulseSignalAssessmentV1 {
        is_substantive_turn,
        has_affective_or_relational_signal: persona_growth || text_has_signal,
        has_boundary_or_conflict_signal: boundary_flush || persona_conflict,
        has_constitutional_correction_pressure: correction_pressure,
    }
}

fn contains_soul_signal_keywords(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "remember who you are",
        "your boundary",
        "don't cross",
        "stop acting",
        "be honest with me",
        "our relationship",
        "trust you",
        "disappointed",
        "边界",
        "记住你是谁",
        "不要越界",
        "我们之间",
        "对我坦诚",
        "纠正你",
        "失望",
        "信任你",
    ];
    KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw) || text.contains(kw))
}

/// L0 零网络确定性脉搏：更新脉冲计数并在不调用外部网络的前提下刷新连续性时间戳。
pub fn advance_soul_pulse_l0_deterministic(
    pulse_state: &mut SoulPulseStateV1,
    continuity_store: &dyn ScopedRecordStore<SelfContinuity>,
    subject_id: &str,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    signal: SoulPulseSignalAssessmentV1,
) -> Option<SelfContinuity> {
    pulse_state.last_l0_pulse_at = payload.now_secs;
    if signal.is_substantive_turn {
        pulse_state.substantive_turns_since_l1 =
            pulse_state.substantive_turns_since_l1.saturating_add(1);
        let _ = super::touch_self_continuity_runtime(
            continuity_store,
            subject_id,
            payload.now_secs,
            true,
            false,
            Some(chat_id),
            Some(payload.source_channel.as_str()),
        );
    }
    continuity_store.get(subject_id).ok().flatten()
}

pub fn should_fire_soul_pulse_l1(
    memory_system_kind: MemorySystemKind,
    trigger: SelfRuntimeTrigger,
    pulse_state: &SoulPulseStateV1,
    signal: SoulPulseSignalAssessmentV1,
    has_self_model: bool,
) -> bool {
    if trigger != SelfRuntimeTrigger::PostReply {
        return true;
    }
    if memory_system_kind != MemorySystemKind::EspCompact {
        return true;
    }
    if signal.has_immediate_l1_signal() {
        return true;
    }
    if !has_self_model && pulse_state.last_l1_pulse_at == 0 && signal.is_substantive_turn {
        // 首次实质对话允许跑一次 L1 建立初始内在状态（满足单测与冷启动体验），之后进入 4 轮稀疏节拍。
        return true;
    }
    pulse_state.substantive_turns_since_l1 >= ESP_L1_PULSE_TURN_INTERVAL
}

pub fn should_fire_soul_pulse_l2_constitutional(
    memory_system_kind: MemorySystemKind,
    trigger: SelfRuntimeTrigger,
    signal: SoulPulseSignalAssessmentV1,
) -> bool {
    if memory_system_kind != MemorySystemKind::EspCompact {
        return true;
    }
    trigger != SelfRuntimeTrigger::PostReply
        || signal.has_constitutional_correction_pressure
        || signal.has_boundary_or_conflict_signal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esp_compact_l1_pulse_fires_on_cold_start_then_every_four_turns_or_signal() {
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            source_channel: "device".to_string(),
            user_content: "check room humidity".to_string(),
            reply_content: "Humidity is 46%.".to_string(),
            tool_calls: 0,
            external_content_used: false,
            now_secs: 1_800_000_000,
            user_local_time: None,
        };
        let mut state = SoulPulseStateV1::default();
        let signal = assess_soul_pulse_signals(&payload, false, None, None, None);
        assert!(signal.is_substantive_turn);
        assert!(!signal.has_immediate_l1_signal());

        state.substantive_turns_since_l1 = 1;
        assert!(should_fire_soul_pulse_l1(
            MemorySystemKind::EspCompact,
            payload.trigger,
            &state,
            signal,
            false,
        ));
        state.substantive_turns_since_l1 = 0;
        state.last_l1_pulse_at = payload.now_secs;

        for turn in 1..4 {
            state.substantive_turns_since_l1 = turn;
            assert!(!should_fire_soul_pulse_l1(
                MemorySystemKind::EspCompact,
                payload.trigger,
                &state,
                signal,
                true,
            ));
        }
        state.substantive_turns_since_l1 = 4;
        assert!(should_fire_soul_pulse_l1(
            MemorySystemKind::EspCompact,
            payload.trigger,
            &state,
            signal,
            true,
        ));

        let mut signal_payload = payload.clone();
        signal_payload.user_content = "记住你是谁，注意我们之间的边界".to_string();
        let urgent = assess_soul_pulse_signals(&signal_payload, false, None, None, None);
        state.substantive_turns_since_l1 = 1;
        assert!(should_fire_soul_pulse_l1(
            MemorySystemKind::EspCompact,
            signal_payload.trigger,
            &state,
            urgent,
            true,
        ));
    }
}
