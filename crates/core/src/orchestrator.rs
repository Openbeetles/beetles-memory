use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PressureLevel {
    #[default]
    Normal = 0,
    Cautious = 1,
    Critical = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpThreadRole {
    Interactive,
    Io,
    Background,
}

pub fn set_current_http_thread_role(_role: HttpThreadRole) {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StorageContentionRisk {
    #[default]
    Healthy,
    Cautious,
    Critical,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct OrchestratorSnapshot {
    pub pressure: PressureLevel,
    pub heap_free_internal: u32,
    pub heap_free_spiram: u32,
    pub heap_largest_block_internal: u32,
    pub storage_used_kb: u32,
    pub storage_total_kb: u32,
    pub inbound_depth: u32,
    pub outbound_depth: u32,
    pub active_http_count: u32,
    pub active_wss_count: u32,
    pub active_agent_tasks: u32,
    pub audio_recording: bool,
    pub audio_playing: bool,
    pub storage_contention_risk: StorageContentionRisk,
}

impl Default for OrchestratorSnapshot {
    fn default() -> Self {
        Self {
            pressure: PressureLevel::Cautious,
            heap_free_internal: 0,
            heap_free_spiram: 0,
            heap_largest_block_internal: 0,
            storage_used_kb: 0,
            storage_total_kb: 0,
            inbound_depth: 0,
            outbound_depth: 0,
            active_http_count: 0,
            active_wss_count: 0,
            active_agent_tasks: 0,
            audio_recording: false,
            audio_playing: false,
            storage_contention_risk: StorageContentionRisk::Cautious,
        }
    }
}

pub fn snapshot() -> OrchestratorSnapshot {
    OrchestratorSnapshot::default()
}

pub fn refresh_heap_if_stale() -> PressureLevel {
    snapshot().pressure
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Interactive,
    Background,
}

pub struct HttpPermitGuard;

pub fn request_http_permit(
    _priority: Priority,
    _timeout: std::time::Duration,
) -> crate::Result<HttpPermitGuard> {
    Ok(HttpPermitGuard)
}

impl PressureLevel {
    pub fn from_byte(value: u8) -> Self {
        match value {
            0 => Self::Normal,
            1 => Self::Cautious,
            _ => Self::Critical,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Cautious => "Cautious",
            Self::Critical => "Critical",
        }
    }
}
