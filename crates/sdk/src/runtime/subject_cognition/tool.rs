use super::{denied, SubjectCognitionBoundary};
use crate::{MemoryEvidenceDocumentReadRequest, MemoryRuntime, Result, ToolCall, ToolSpec};
use bm_core::memory::{GovernedEvidenceSourceRef, SubjectSoulSourceRefV1};
use std::{cell::Cell, sync::Arc};

/// Only the trusted, schema-aware executor may classify a result.
/// Control is for approved operation metadata, never for private observations.
pub enum SubjectToolResult {
    Control(String),
    Ephemeral(String),
    Evidence(VerifiedSubjectEvidence),
}

/// Borrowed policy view. A provider receives the approved body, not this reference.
#[derive(Clone, Copy)]
pub enum SubjectToolResultKind<'a> {
    Control,
    Ephemeral,
    Evidence(&'a GovernedEvidenceSourceRef),
}

/// Acquired from the current store, bound to one tool invocation.
pub struct VerifiedSubjectEvidence {
    invocation: Arc<()>,
    source: GovernedEvidenceSourceRef,
    body: String,
}

/// Local and synchronous. A successful check is not a durable grant.
pub struct SubjectToolGuard<'a> {
    runtime: &'a MemoryRuntime,
    check_boundary: &'a dyn Fn(SubjectCognitionBoundary<'_>) -> Result<()>,
    history: &'a [crate::Message],
    limit: usize,
    spec: &'a ToolSpec,
    call: &'a ToolCall,
    invocation: Arc<()>,
    refused: Cell<bool>,
    #[cfg(feature = "deferred-source-proof")]
    attester: Cell<Option<&'a dyn super::deferred::Attester>>,
}

impl<'a> SubjectToolGuard<'a> {
    pub(super) fn new(
        #[cfg(feature = "deferred-source-proof")] attester: &'a dyn super::deferred::Attester,
        runtime: &'a MemoryRuntime,
        check_boundary: &'a dyn Fn(SubjectCognitionBoundary<'_>) -> Result<()>,
        history: &'a [crate::Message],
        limit: usize,
        spec: &'a ToolSpec,
        call: &'a ToolCall,
    ) -> Self {
        Self {
            runtime,
            check_boundary,
            history,
            limit,
            spec,
            call,
            invocation: Arc::new(()),
            refused: Cell::new(false),
            #[cfg(feature = "deferred-source-proof")]
            attester: Cell::new(Some(attester)),
        }
    }

    fn checked<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.refused.replace(true) {
            return Err(denied());
        }
        let value = operation()?;
        self.refused.set(false);
        Ok(value)
    }

    /// Reauthorize a separate public request. The trusted host must also
    /// approve the body and account for every attempt.
    pub fn check_network(&self, url: &str) -> Result<()> {
        self.check()?;
        self.checked(|| {
            if url.trim().is_empty() {
                return Err(denied());
            }
            (self.check_boundary)(SubjectCognitionBoundary::Network {
                history: self.history,
                tools: &[],
                url,
            })
        })
    }

    /// Prepare once. Activation requires successful turn completion and a
    /// durable host receipt. This proof never authorizes an external effect.
    #[cfg(feature = "deferred-source-proof")]
    pub fn attest_deferred(
        &self,
        effect: &super::DeferredEffect<'_>,
    ) -> Result<super::DeferredSourceProof> {
        self.check()?;
        let proof = self.checked(|| {
            self.attester
                .take()
                .ok_or_else(denied)?
                .attest(self.call, effect)
        })?;
        self.check()?;
        Ok(proof)
    }

    /// Repeat after approval or any other wait, just before the host commits.
    pub fn check(&self) -> Result<()> {
        self.checked(|| {
            (self.check_boundary)(SubjectCognitionBoundary::Tool {
                history: self.history,
                spec: self.spec,
                call: self.call,
            })
        })
    }

    pub fn evidence_document(
        &self,
        document_id: &str,
        owner_revision: u64,
        source_revision: u64,
        content_digest: &str,
    ) -> Result<VerifiedSubjectEvidence> {
        self.check()?;
        self.checked(|| {
            let (source, body) = read(self.runtime, document_id)?;
            if source.owner_revision != owner_revision
                || source.source_revision != source_revision
                || source.content_digest != content_digest
            {
                return Err(denied());
            }
            Ok(VerifiedSubjectEvidence {
                invocation: self.invocation.clone(),
                source,
                body,
            })
        })
    }

    pub(super) fn resolve(
        &self,
        result: SubjectToolResult,
    ) -> Result<(String, Option<SubjectSoulSourceRefV1>, bool)> {
        self.checked(|| {
            let (output, kind) = match &result {
                SubjectToolResult::Control(s) => (s, SubjectToolResultKind::Control),
                SubjectToolResult::Ephemeral(s) => (s, SubjectToolResultKind::Ephemeral),
                SubjectToolResult::Evidence(e) if Arc::ptr_eq(&self.invocation, &e.invocation) => {
                    (&e.body, SubjectToolResultKind::Evidence(&e.source))
                }
                _ => return Err(denied()),
            };
            if output.len() > self.limit {
                return Err(denied());
            }
            (self.check_boundary)(SubjectCognitionBoundary::Result {
                history: self.history,
                call: self.call,
                output,
                kind,
            })?;
            match result {
                SubjectToolResult::Control(s) => Ok((s, None, false)),
                SubjectToolResult::Ephemeral(s) => Ok((s, None, true)),
                SubjectToolResult::Evidence(e) => {
                    validate(self.runtime, &e.source)?;
                    Ok((
                        e.body,
                        Some(SubjectSoulSourceRefV1::Evidence(e.source)),
                        false,
                    ))
                }
            }
        })
    }
}

fn read(runtime: &MemoryRuntime, id: &str) -> Result<(GovernedEvidenceSourceRef, String)> {
    if runtime.scoped_runtime().relationship_scope.is_some() {
        return Err(denied());
    }
    let mut found = None;
    runtime
        .read_evidence_with_sources(
            MemoryEvidenceDocumentReadRequest {
                memory_space_id: runtime.memory_space_id().to_owned(),
                document_ids: vec![id.to_owned()],
            },
            |doc, source| {
                if found.is_some()
                    || doc.mounted_subject_id != runtime.config.subject_id
                    || !doc.permits_subject_cognition()
                {
                    return Err(denied());
                }
                found = Some(source.clone());
                Ok(())
            },
        )
        .and_then(|report| {
            let mut docs = report.documents.into_iter();
            let doc = docs.next().ok_or_else(denied)?;
            Ok((found.ok_or_else(denied)?, doc.body))
        })
}

fn validate(runtime: &MemoryRuntime, expected: &GovernedEvidenceSourceRef) -> Result<()> {
    // Source refs carry immutable instance-bound owners. Public exact reads
    // take business IDs and bind them once to the current mount.
    let logical = bm_core::memory::EvidenceDocumentScope::SubjectPrivate
        .document_name(
            &runtime.config.subject_id,
            expected.owner_incarnation,
            &expected.owner_ref.owner_id,
        )
        .map_err(|_| denied())?;
    if read(runtime, logical)?.0 != *expected {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn recheck(
    runtime: &MemoryRuntime,
    dependencies: &[SubjectSoulSourceRefV1],
) -> Result<()> {
    for dep in dependencies {
        if let SubjectSoulSourceRefV1::Evidence(source) = dep {
            validate(runtime, source)?;
        }
    }
    Ok(())
}
