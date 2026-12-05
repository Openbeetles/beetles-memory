use super::*;

impl StorePlatform {
    /// Cumulative raw message position at the leased source turn. The model only receives
    /// the separately redacted source turn. Extraction uses the position as its watermark.
    pub(crate) fn governance_source_message_count(
        &self,
        source: &TranscriptTurnRecord,
    ) -> Result<usize> {
        let stage = "governance_source_snapshot";
        let head = self
            .load_catalog_head_exact(&source.key, &source.subject)?
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "source transcript is missing its conversation catalog",
                )
            })?;
        let end = head
            .last_sequence
            .ok_or_else(|| Error::config(stage, "source conversation has no final sequence"))?;
        if source.sequence == 0 || source.sequence > end {
            return Err(Error::config(
                stage,
                "leased source is outside the conversation catalog",
            ));
        }
        let count = if source.sequence == end {
            head.message_count
        } else {
            let (_, manifest, _) =
                self.load_conversation_recall_manifest(&source.key, &source.subject)?;
            let manifest = manifest
                .ok_or_else(|| Error::config(stage, "source conversation manifest is missing"))?;
            if manifest.revision != head.revision || manifest.head_digest != head.head_digest {
                return Err(Error::conflict(
                    stage,
                    "source conversation changed while reading the extraction position",
                ));
            }
            let prefix = source.sequence <= end - source.sequence;
            let (first, last) = if prefix {
                (1, source.sequence)
            } else {
                (source.sequence + 1, end)
            };
            let mut messages = 0u64;
            for page in Self::conversation_page_for_sequence(first)?
                ..=Self::conversation_page_for_sequence(last)?
            {
                let records = self.load_validated_conversation_page_records(
                    &source.key,
                    &source.subject,
                    &manifest,
                    page,
                )?;
                for record in records
                    .into_iter()
                    .filter(|r| (first..=last).contains(&r.sequence))
                {
                    messages = messages
                        .checked_add(
                            (record.input_messages.len() + record.assistant_messages.len()) as u64,
                        )
                        .ok_or_else(|| {
                            Error::config(stage, "source conversation message count overflow")
                        })?;
                }
            }
            if prefix {
                messages
            } else {
                head.message_count.checked_sub(messages).ok_or_else(|| {
                    Error::config(stage, "source message suffix exceeds conversation count")
                })?
            }
        };
        usize::try_from(count)
            .map_err(|_| Error::config(stage, "source message position does not fit the host"))
    }
}
