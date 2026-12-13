//! Simulated private governance. The model has no access to stores or case labels.
use super::*;
use crate::llm::{LlmModelCompat, LlmResponse, StopReason, ToolSpec};
use crate::memory::{LongTermMemoryEntry, PrivateGardenDoc};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};

const SUBJECT: &str = "subject-a";
const SOON: &str = "十分钟后再看";
const LATER: &str = "二十分钟再看";
const STOP: &str = "暂停自动回看";

#[derive(Default)]
struct PreviewModel(AtomicUsize);

impl LlmClient for PreviewModel {
    fn model_compat(&self) -> LlmModelCompat {
        LlmModelCompat::default()
    }

    fn chat(
        &self,
        _: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: Option<&[ToolSpec]>,
        _: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        self.0.fetch_add(1, Ordering::Relaxed);
        assert_eq!(system, AUTONOMY_STRATEGY_SYSTEM_PROMPT);
        assert!(tools.is_none());
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "user");
        let prompt = &messages[0].content;
        for excluded in ["private-path", "SEALED_SENTINEL", "RELATIONSHIP_SENTINEL"] {
            assert!(!prompt.contains(excluded));
        }
        let mut rows = prompt
            .lines()
            .filter_map(|line| serde_json::from_str::<(String, String)>(line).ok());
        let content = if let Some((role, preview)) = rows.next() {
            assert_eq!(role, "diary");
            assert!(rows.next().is_none());
            let interval = match preview.as_str() {
                SOON => Some(600),
                LATER => Some(1200),
                STOP => None,
                _ => panic!("unexpected private data"),
            };
            // Echo the private text into an inward field to test the readout boundary.
            serde_json::json!({
                "cadence_reason": preview,
                "idle_enabled": interval.is_some(),
                "idle_interval_secs": interval.unwrap_or_default()
            })
            .to_string()
        } else {
            "null".to_owned()
        };
        Ok(LlmResponse {
            content,
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

struct Offline;
impl LlmHttpClient for Offline {
    fn do_post(
        &mut self,
        _: &str,
        _: &[(&str, &str)],
        _: &[u8],
    ) -> Result<(u16, crate::platform::ResponseBody)> {
        panic!("no network in a synthetic refresh")
    }
}

#[derive(Default)]
struct Stores {
    docs: Vec<PrivateGardenDocRecord>,
    strategy: Mutex<Option<AutonomyStrategy>>,
}

impl Stores {
    fn refresh(
        &self,
        model: &PreviewModel,
        profile: MemoryProfile,
        now_secs: u64,
        pressure: PressureLevel,
    ) -> AutonomyStrategyRefreshOutcome {
        run_autonomy_strategy_refresh(
            &mut Offline,
            model,
            AutonomyStrategyRefreshContext {
                session_store: self,
                session_summary_store: self,
                execution_state_store: self,
                long_term_memory_store: self,
                self_model_store: self,
                inner_life_store: self,
                self_continuity_store: self,
                private_doc_store: self,
                private_garden_store: self,
                world_sense_store: self,
                autonomy_strategy_store: self,
            },
            AutonomyStrategyRefreshInput {
                mounted_subject_id: SUBJECT,
                chat_id: "conversation-b",
                channel: "local",
                ingress: IngressKind::User,
                user_content: "整理记录。\n请核对来源。",
                reply_content: "已核对。",
                pressure,
                tool_calls: 0,
                now_secs,
            },
            profile,
        )
        .unwrap()
    }
}

#[test]
fn received_preview_controls_stored_interval_and_can_stop_an_existing_schedule() {
    assert_eq!(SOON.len(), LATER.len());
    assert_eq!(SOON.len(), STOP.len());
    for profile in [MemoryProfile::Embedded, MemoryProfile::Standard] {
        let model = PreviewModel::default();
        for (preview, expected) in [(SOON, Some(600)), (LATER, Some(1200)), (STOP, None)] {
            let mut stores = Stores::default();
            for (now, text, interval) in [(10_000, preview, expected), (12_000, STOP, None)] {
                stores.docs = vec![record("diary/private-path", text)];
                stores.docs[0].updated_at = now;
                assert_eq!(
                    stores.refresh(&model, profile, now, PressureLevel::Normal),
                    AutonomyStrategyRefreshOutcome::Updated
                );
                let strategy = AutonomyStrategyStore::get(&stores, SUBJECT)
                    .unwrap()
                    .unwrap();
                assert_eq!(strategy.cadence_reason, text);
                assert_eq!(strategy.updated_at, now);
                assert_eq!(strategy.idle_enabled, interval.is_some());
                assert_eq!(
                    autonomy_idle_interval_secs(Some(&strategy), profile),
                    interval
                );
                let continuity = SelfContinuity {
                    last_autonomy_run_at: now,
                    ..Default::default()
                };
                let cadence =
                    compile_autonomy_cadence_readout(Some(&strategy), Some(&continuity), None);
                assert_eq!(cadence.availability, AutonomyCadenceAvailability::Ready);
                assert_eq!(cadence.idle_interval_secs, interval);
                assert_eq!(
                    cadence.next_eligible_idle_at,
                    interval.map(|secs| now + secs)
                );
                let public = serde_json::to_string(&cadence).unwrap();
                for private in [SOON, LATER, STOP, "private-path", "cadence_reason"] {
                    assert!(!public.contains(private));
                }
            }
        }
        assert_eq!(model.0.load(Ordering::Relaxed), 6);
    }
}

#[test]
fn absent_and_ineligible_previews_do_not_set_a_strategy_and_pressure_skips_the_model() {
    for profile in [MemoryProfile::Embedded, MemoryProfile::Standard] {
        let model = PreviewModel::default();
        let mut stores = Stores::default();
        for docs in [
            vec![],
            vec![record("sealed/private-path", "SEALED_SENTINEL")],
            vec![record("relationship/private-path", "RELATIONSHIP_SENTINEL")],
            vec![record("diary/private-path", &"\"".repeat(160))],
        ] {
            stores.docs = docs;
            assert_eq!(
                stores.refresh(&model, profile, 10_000, PressureLevel::Normal),
                AutonomyStrategyRefreshOutcome::Skipped
            );
            assert!(AutonomyStrategyStore::get(&stores, SUBJECT)
                .unwrap()
                .is_none());
        }
        assert_eq!(model.0.load(Ordering::Relaxed), 4);
        stores.docs = vec![record("diary/private-path", SOON)];
        assert_eq!(
            stores.refresh(&model, profile, 10_000, PressureLevel::Critical),
            AutonomyStrategyRefreshOutcome::Skipped
        );
        assert_eq!(model.0.load(Ordering::Relaxed), 4);
        assert!(AutonomyStrategyStore::get(&stores, SUBJECT)
            .unwrap()
            .is_none());
    }
}

impl AutonomyStrategyStore for Stores {
    fn get(&self, subject: &str) -> Result<Option<AutonomyStrategy>> {
        assert_eq!(subject, SUBJECT);
        Ok(self.strategy.lock().unwrap().clone())
    }
    fn set(&self, subject: &str, value: &AutonomyStrategy) -> Result<()> {
        assert_eq!(subject, SUBJECT);
        *self.strategy.lock().unwrap() = Some(value.clone());
        Ok(())
    }
    fn clear(&self, _: &str) -> Result<()> {
        unreachable!()
    }
}

impl PrivateGardenStore for Stores {
    fn list(&self, subject: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        assert_eq!(subject, SUBJECT);
        Ok(self.docs.iter().take(limit).cloned().collect())
    }
    fn read(&self, _: &str, _: &str) -> Result<Option<PrivateGardenDoc>> {
        panic!("strategy only needs previews")
    }
    fn write(&self, _: &str, _: &str, _: &str, _: u64) -> Result<PrivateGardenDocRecord> {
        unreachable!()
    }
    fn move_doc(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        unreachable!()
    }
    fn delete(&self, _: &str, _: &str) -> Result<bool> {
        unreachable!()
    }
}

macro_rules! empty_state {
    ($port:ident, $value:ty) => {
        impl $port for Stores {
            fn get(&self, _: &str) -> Result<Option<$value>> {
                Ok(None)
            }
            fn set(&self, _: &str, _: &$value) -> Result<()> {
                unreachable!()
            }
            fn clear(&self, _: &str) -> Result<()> {
                unreachable!()
            }
        }
    };
}
empty_state!(ExecutionStateStore, ExecutionState);
empty_state!(SelfModelStore, SelfModel);
empty_state!(InnerLifeStore, InnerLife);
empty_state!(SelfContinuityStore, SelfContinuity);
empty_state!(PrivateDocStore, PrivateDocWorkspace);
empty_state!(WorldSenseStore, WorldSense);

impl SessionSummaryStore for Stores {
    fn get(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> Result<()> {
        unreachable!()
    }
}

impl SessionStore for Stores {
    fn append(&self, _: &str, _: &str, _: &str) -> Result<()> {
        unreachable!()
    }
    fn load_recent(&self, _: &str, _: usize) -> Result<Vec<SessionMessage>> {
        Ok(vec![])
    }
    fn clear(&self, _: &str) -> Result<()> {
        unreachable!()
    }
    fn list_chat_ids(&self) -> Result<Vec<String>> {
        unreachable!()
    }
}

impl LongTermMemoryReadStore for Stores {
    fn recall(&self, _: &str, _: Option<&str>, _: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(vec![])
    }
    fn get(&self, _: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(None)
    }
    fn list(&self, _: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(vec![])
    }
    fn count(&self) -> Result<usize> {
        Ok(0)
    }
}
