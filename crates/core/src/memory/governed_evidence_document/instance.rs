//! The SDK binds the registered owner component before computing any owner
//! references. A reference is immutable and cannot be rebound on input.
use super::*;

const RESERVED: &str = "bm.evidence.instance:";

impl EvidenceDocumentScope {
    /// The subject is the registry's already bound storage component.
    pub fn bind_document_id(self, subject: &str, incarnation: u64, id: &str) -> Result<String> {
        if id.is_empty() || id.trim() != id || id.starts_with(RESERVED) || incarnation == 0 {
            return Err(Error::invalid_input(
                "evidence_document_identity",
                "invalid_business_id",
            ));
        }
        Ok(if self == Self::SubjectPrivate && incarnation > 1 {
            format!("{RESERVED}{incarnation}:{}:{subject}:{id}", subject.len())
        } else {
            id.to_owned()
        })
    }

    pub fn document_name<'a>(
        self,
        subject: &str,
        incarnation: u64,
        id: &'a str,
    ) -> Result<&'a str> {
        let fail = || Error::config_code("evidence_document_identity", "invalid_evidence_owner");
        let logical = if self == Self::SubjectPrivate && incarnation > 1 {
            let (generation, name) = unbind(subject, id).ok_or_else(fail)?;
            if generation != incarnation {
                return Err(fail());
            }
            name
        } else {
            id
        };
        if incarnation == 0
            || logical.trim().is_empty()
            || logical != logical.trim()
            || logical.starts_with(RESERVED)
        {
            return Err(fail());
        }
        Ok(logical)
    }
}

fn unbind<'a>(subject: &str, id: &'a str) -> Option<(u64, &'a str)> {
    let (generation, remainder) = id.strip_prefix(RESERVED)?.split_once(':')?;
    let (size, data) = remainder.split_once(':')?;
    if size != subject.len().to_string()
        || generation.starts_with('0')
        || !generation.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let name = data.strip_prefix(subject)?.strip_prefix(':')?;
    Some((generation.parse().ok()?, name))
}

pub(super) fn document_id_len(draft: &GovernedEvidenceDocumentDraft) -> usize {
    unbind(&draft.mounted_subject_id, &draft.document_id)
        .map(|(_, id)| id)
        .unwrap_or(&draft.document_id)
        .len()
}
