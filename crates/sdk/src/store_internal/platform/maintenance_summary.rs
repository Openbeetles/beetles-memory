use super::*;

/// The model may take long enough for another connection to withdraw its input.
/// Compare the captured conversation head in the same transaction as its summary.
struct MaintenanceSummary {
    store: StorePlatform,
    chat: String,
    source: Vec<StoreJsonPrecondition>,
}

impl StorePlatform {
    pub(crate) fn maintenance_summary_store(
        &self,
        key: &ConversationKey,
        subject: &str,
        chat: &str,
    ) -> Result<Arc<dyn SessionSummaryStore>> {
        let address = catalog_head_key(key, subject);
        let mut source = Vec::new();
        push_exact_json_precondition(
            &mut source,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &address,
            self.engine
                .get_json_value(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &address)?,
        )?;
        Ok(Arc::new(MaintenanceSummary {
            store: self.clone(),
            chat: chat.to_owned(),
            source,
        }))
    }
}

impl SessionSummaryStore for MaintenanceSummary {
    fn get(&self, chat: &str) -> Result<Option<String>> {
        SessionSummaryStore::get(&self.store, chat)
    }

    fn get_with_count(&self, chat: &str) -> Result<Option<(String, usize)>> {
        SessionSummaryStore::get_with_count(&self.store, chat)
    }

    fn set(&self, chat: &str, summary: &str) -> Result<()> {
        let count = self.get_with_count(chat)?.map_or(0, |record| record.1);
        self.set_with_count(chat, summary, count)
    }

    fn set_with_count(&self, chat: &str, summary: &str, message_count: usize) -> Result<()> {
        if chat != self.chat {
            return Err(Error::config(
                "archive.session_summary.write",
                "conversation changed",
            ));
        }
        self.store.put_archive_json_owner_checked(
            "archive.session_summary.write",
            "session_summary",
            chat,
            &SessionSummaryRecord {
                summary: summary.to_owned(),
                message_count,
            },
            self.source.clone(),
        )
    }
}
