//! Terminal metadata retains the predecessor's boundary without retaining its chat id.
use super::{
    hash_control_field, is_control_sha256, Digest, Error, LongTermMemoryEntry,
    LongTermMemorySourceScope, LongTermMemoryVersionMaterial, Result, Sha256,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LongTermTombstoneScope {
    Chat(String),
    User,
    World,
}

impl LongTermTombstoneScope {
    pub fn from_entry(entry: &LongTermMemoryEntry, space: &str) -> Result<Self> {
        Self::bind(
            entry.source_scope,
            entry.source_chat_id.as_deref(),
            space,
            &entry.id,
        )
    }

    pub(super) fn from_owner(owner: &LongTermMemoryVersionMaterial) -> Result<Self> {
        Self::bind(
            owner.governed_content.source_scope,
            owner.governed_content.source_chat_id.as_deref(),
            &owner.memory_space_id,
            &owner.owner_ref.owner_id,
        )
    }

    fn bind(
        scope: LongTermMemorySourceScope,
        source_chat: Option<&str>,
        space: &str,
        record: &str,
    ) -> Result<Self> {
        Ok(match scope {
            LongTermMemorySourceScope::User => Self::User,
            LongTermMemorySourceScope::World => Self::World,
            LongTermMemorySourceScope::Chat => {
                let chat = source_chat
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| {
                        Error::config_code("long_term_control_tombstone", "missing_chat_binding")
                    })?;
                Self::Chat(commitment(space, record, chat))
            }
        })
    }

    pub(super) fn valid(&self) -> bool {
        !matches!(self, Self::Chat(digest) if !is_control_sha256(digest))
    }

    pub(super) fn permits(&self, space: &str, record: &str, chat: &str) -> bool {
        match self {
            Self::Chat(expected) => {
                !chat.trim().is_empty() && *expected == commitment(space, record, chat)
            }
            Self::User | Self::World => true,
        }
    }
}

fn commitment(space: &str, record: &str, chat: &str) -> String {
    let mut hasher = Sha256::new();
    for field in ["bm/terminal-chat/1", space, record, chat] {
        hash_control_field(&mut hasher, field.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}
