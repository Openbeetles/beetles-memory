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
