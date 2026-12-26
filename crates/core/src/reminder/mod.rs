//! 共享提醒领域层：持久提醒模型与规范化。
//! Shared reminder domain: durable reminder model and normalization.

use crate::constants::REMIND_AT_MAX_CONTEXT_LEN;
use crate::error::{Error, Result};
use crate::util::truncate_content_to_max;
use serde::{Deserialize, Serialize};

pub const MAX_REMINDER_ID_CHARS: usize = 128;
pub const MAX_REMINDER_CHANNEL_CHARS: usize = 32;
pub const MAX_REMINDER_CHAT_ID_CHARS: usize = 160;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReminderItem {
    pub id: String,
    pub channel: String,
    pub chat_id: String,
    pub at_unix_secs: u64,
    pub context: String,
    #[serde(default)]
    pub updated_at: u64,
}

pub fn normalize_reminder_item(mut item: ReminderItem) -> Result<ReminderItem> {
    item.id = normalize_field(&item.id, MAX_REMINDER_ID_CHARS);
    if item.id.is_empty() {
        return Err(Error::config("reminder_item", "id must not be empty"));
    }
    item.channel = normalize_field(&item.channel, MAX_REMINDER_CHANNEL_CHARS);
    if item.channel.is_empty() {
        return Err(Error::config("reminder_item", "channel must not be empty"));
    }
    item.chat_id = normalize_field(&item.chat_id, MAX_REMINDER_CHAT_ID_CHARS);
    if item.chat_id.is_empty() {
        return Err(Error::config("reminder_item", "chat_id must not be empty"));
    }
    if item.at_unix_secs == 0 {
        return Err(Error::config("reminder_item", "at_unix_secs must be > 0"));
    }
    item.context = normalize_field(&item.context, REMIND_AT_MAX_CONTEXT_LEN);
    if item.context.is_empty() {
        return Err(Error::config("reminder_item", "context must not be empty"));
    }
    Ok(item)
}

fn normalize_field(value: &str, max_chars: usize) -> String {
    truncate_content_to_max(value.trim(), max_chars)
        .trim()
        .to_string()
}
