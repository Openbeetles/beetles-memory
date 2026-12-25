use bm_sdk::{
    ErrorClass, LlmClient, LlmHttpClient, MemoryMutationExecution, MemoryProjectionRequest,
    MemoryRuntime, Result, RuntimeBudgetLease,
};

use crate::{
    AdapterCapabilityReportV2, AdapterCommand, AdapterEnvelope, AdapterErrorKey,
    AdapterMutationReceiptV1, AdapterOperation, AdapterProjectionReport, AdapterResponse,
    AdapterSdkReport, AdapterTurnFinalizeReport, ExternalAiMemoryProtocolVersion, TransportKind,
};

pub struct AdapterRuntimeServices<'a> {
    pub http: Option<&'a mut dyn LlmHttpClient>,
    pub llm: Option<&'a (dyn LlmClient + Send + Sync)>,
    /// Trusted invocation context; never reconstructed from the wire envelope.
    pub procedural_submission: Option<&'a bm_sdk::MemoryProceduralSubmissionCapability>,
}

impl<'a> AdapterRuntimeServices<'a> {
    pub const fn none() -> Self {
        Self {
            http: None,
            llm: None,
            procedural_submission: None,
        }
    }
}

pub fn dispatch_adapter_command(
    runtime: &MemoryRuntime,
    envelope: AdapterEnvelope<AdapterCommand>,
) -> Result<AdapterResponse<AdapterSdkReport>> {
    let lease = runtime.acquire_runtime_budget_lease()?;
    dispatch_adapter_command_with_services(
        runtime,
        &lease,
        envelope,
        AdapterRuntimeServices::none(),
    )
}

pub fn project_adapter_report(
    runtime: &MemoryRuntime,
    request: MemoryProjectionRequest,
) -> Result<AdapterProjectionReport> {
    let lease = runtime.acquire_runtime_budget_lease()?;
    runtime.execute_with_runtime_budget_lease(&lease, || {
        runtime
            .project_safe(request)
            .map(AdapterProjectionReport::from)
    })
}

pub fn project_adapter_report_with_external_snippets(
    runtime: &MemoryRuntime,
    request: MemoryProjectionRequest,
    external_grounded_snippets: &[bm_sdk::ExternalGroundedSnippetV1],
) -> Result<AdapterProjectionReport> {
    let lease = runtime.acquire_runtime_budget_lease()?;
    runtime.execute_with_runtime_budget_lease(&lease, || {
        runtime
            .project_safe_with_options(
                request,
                bm_sdk::MemoryProjectionOptions::new()
                    .external_snippets(external_grounded_snippets),
            )
            .map(AdapterProjectionReport::from)
    })
}

pub fn dispatch_adapter_command_with_services(
    runtime: &MemoryRuntime,
    lease: &RuntimeBudgetLease,
    envelope: AdapterEnvelope<AdapterCommand>,
    services: AdapterRuntimeServices<'_>,
) -> Result<AdapterResponse<AdapterSdkReport>> {
    if envelope.protocol_version == ExternalAiMemoryProtocolVersion::V1
        && envelope.operation.mutation_reliability()
            != crate::AdapterMutationReliability::NotMutation
    {
        return Ok(AdapterResponse::Rejected {
            request_id: envelope.request_id,
            audit_id: envelope.audit_id,
            error_key: AdapterErrorKey::RuntimeBindingMismatch,
            reason: "mutation operations require beetle-memory.external-ai.v2".to_string(),
        });
    }
    if envelope.protocol_version == ExternalAiMemoryProtocolVersion::V2
        && envelope.operation.mutation_reliability()
            == crate::AdapterMutationReliability::DurableStoreReceipt
        && envelope
            .mutation_operation_id
            .as_deref()
            .is_none_or(|value| value.is_empty() || value != value.trim())
    {
        return Ok(AdapterResponse::Rejected {
            request_id: envelope.request_id,
            audit_id: envelope.audit_id,
            error_key: AdapterErrorKey::MutationOperationIdRequired,
            reason: "V2 durable mutation requires a non-empty canonical mutation_operation_id"
                .to_string(),
        });
    }
    if let Some(reason) = envelope.runtime_binding.mismatch_reason(runtime, lease) {
        return Ok(AdapterResponse::Rejected {
            request_id: envelope.request_id,
            audit_id: envelope.audit_id,
            error_key: AdapterErrorKey::RuntimeBindingMismatch,
            reason: reason.to_string(),
        });
    }
    if let Some(reason) = envelope
        .runtime_binding
        .source_mismatch_reason(&envelope.source)
    {
        return Ok(AdapterResponse::Rejected {
            request_id: envelope.request_id,
            audit_id: envelope.audit_id,
            error_key: AdapterErrorKey::RuntimeBindingMismatch,
            reason: reason.to_string(),
        });
    }
    let request_id = envelope.request_id.clone();
    let audit_id = envelope.audit_id.clone();
    match runtime.execute_with_runtime_budget_lease(lease, || {
        dispatch_adapter_command_with_services_in_lease(runtime, envelope, services)
    }) {
        Err(bm_sdk::Error::CapabilityUnavailable {
            capability, reason, ..
        }) => {
            let error_key = match reason {
                bm_sdk::CapabilityUnavailableReason::ForbiddenByPrivacyPolicy
                | bm_sdk::CapabilityUnavailableReason::PermissionDenied => {
                    AdapterErrorKey::Forbidden
                }
                bm_sdk::CapabilityUnavailableReason::ForbiddenByProfile
                | bm_sdk::CapabilityUnavailableReason::UncompiledFeature
                | bm_sdk::CapabilityUnavailableReason::DisabledByPolicy => {
                    AdapterErrorKey::UnsupportedOperation
                }
            };
            Ok(AdapterResponse::Rejected {
                request_id,
                audit_id,
                error_key,
                reason: format!("capability unavailable: {capability} ({reason})"),
            })
        }
        other => other,
    }
}

fn dispatch_adapter_command_with_services_in_lease(
    runtime: &MemoryRuntime,
    envelope: AdapterEnvelope<AdapterCommand>,
    services: AdapterRuntimeServices<'_>,
) -> Result<AdapterResponse<AdapterSdkReport>> {
    if envelope.operation != envelope.payload.operation() {
        return Ok(AdapterResponse::Rejected {
            request_id: envelope.request_id,
            audit_id: envelope.audit_id,
            error_key: AdapterErrorKey::OperationMismatch,
            reason: "adapter envelope operation does not match payload command".to_string(),
        });
    }

    let request_id = envelope.request_id;
    let audit_id = envelope.audit_id;
    let transport = envelope.transport;
    let authenticated = envelope.auth.authenticated;
    let mutation_operation_id = envelope.mutation_operation_id;
    if transport == TransportKind::Mcp
        && matches!(
            envelope.operation,
            AdapterOperation::FinalizeTurn
                | AdapterOperation::CreateConversation
                | AdapterOperation::UpdateConversationMeta
                | AdapterOperation::BeginTurn
                | AdapterOperation::AppendTurnItems
                | AdapterOperation::FinishTurn
                | AdapterOperation::RecordWorkMilestone
                | AdapterOperation::ReadTurnItemsPage
                | AdapterOperation::ReadTranscriptBlob
                | AdapterOperation::ExportTranscript
        )
    {
        return Ok(AdapterResponse::Rejected {
            request_id,
            audit_id,
            error_key: AdapterErrorKey::Forbidden,
            reason: "mcp transport forbids direct turn mutation and raw transcript blob/export operations".to_string(),
        });
    }
    let AdapterRuntimeServices {
        http,
        llm,
        procedural_submission,
    } = services;
    let mut committed_receipt = None;
    let report = match envelope.payload {
        AdapterCommand::Write(request) => {
            let operation_id = mutation_operation_id
                .as_deref()
                .expect("V2 durable mutation identity validated before dispatch");
            match runtime.write_operation(operation_id, request) {
                Ok(MemoryMutationExecution::Committed { report, receipt }) => {
                    committed_receipt = Some(AdapterMutationReceiptV1::from_operation_id(
                        operation_id,
                        &receipt,
                    ));
                    AdapterSdkReport::Write(Box::new(report))
                }
                Ok(MemoryMutationExecution::Replayed { receipt }) => {
                    return Ok(AdapterResponse::Replayed {
                        request_id,
                        audit_id,
                        mutation_operation_id: operation_id.to_string(),
                        receipt: AdapterMutationReceiptV1::from_operation_id(
                            operation_id,
                            &receipt,
                        ),
                    });
                }
                Ok(MemoryMutationExecution::Rejected { report }) => {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::RuntimeRejected,
                        reason: report.reason,
                    });
                }
                Err(error) if error.class() == Some(ErrorClass::Conflict) => {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::MutationOperationConflict,
                        reason: "mutation_operation_id is already committed for a different intent"
                            .to_string(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        AdapterCommand::FinalizeTurn(request) => {
            let turn_id = request.turn.turn_id.clone();
            let report =
                match procedural_submission.filter(|_| request.learning.has_authorized_content()) {
                    Some(capability) => {
                        runtime.finalize_turn_with_procedural_evidence(capability, *request)?
                    }
                    None => runtime.finalize_turn(*request)?,
                };
            AdapterSdkReport::FinalizeTurn(Box::new(AdapterTurnFinalizeReport::from_sdk(
                turn_id, report,
            )))
        }
        AdapterCommand::Recall(request) => {
            AdapterSdkReport::Recall(Box::new(runtime.recall(request)?))
        }
        AdapterCommand::Project(request) => {
            AdapterSdkReport::Project(Box::new(project_adapter_report(runtime, request)?))
        }
        AdapterCommand::ProjectWithExternalSnippets {
            request,
            external_grounded_snippets,
        } => AdapterSdkReport::Project(Box::new(project_adapter_report_with_external_snippets(
            runtime,
            request,
            &external_grounded_snippets,
        )?)),
        AdapterCommand::Maintain(request) => {
            let Some(http) = http else {
                return Ok(AdapterResponse::Rejected {
                    request_id,
                    audit_id,
                    error_key: AdapterErrorKey::UnsupportedOperation,
                    reason: "maintain requires an injected LLM HTTP client".to_string(),
                });
            };
            let Some(llm) = llm else {
                return Ok(AdapterResponse::Rejected {
                    request_id,
                    audit_id,
                    error_key: AdapterErrorKey::UnsupportedOperation,
                    reason: "maintain requires an injected LLM client".to_string(),
                });
            };
            AdapterSdkReport::Maintain(Box::new(runtime.maintain(http, llm, request)?))
        }
        AdapterCommand::Inspect(request) => {
            AdapterSdkReport::Inspect(Box::new(runtime.inspect(request)?))
        }
        AdapterCommand::Recover(request) => {
            AdapterSdkReport::Recover(Box::new(runtime.recover(request)?))
        }
        AdapterCommand::Replay(request) => {
            AdapterSdkReport::Replay(Box::new(runtime.replay(request)?))
        }
        AdapterCommand::LongTermList(request) => {
            AdapterSdkReport::LongTermList(Box::new(runtime.list_long_term_memory(request)?))
        }
        AdapterCommand::LongTermDetail(request) => {
            AdapterSdkReport::LongTermDetail(Box::new(runtime.get_long_term_memory(request)?))
        }
        AdapterCommand::LongTermMutate(request) => {
            let operation_id = mutation_operation_id
                .as_deref()
                .expect("V2 durable mutation identity validated before dispatch");
            match runtime.mutate_long_term_memory_operation(operation_id, *request) {
                Ok(MemoryMutationExecution::Committed { report, receipt }) => {
                    committed_receipt = Some(AdapterMutationReceiptV1::from_operation_id(
                        operation_id,
                        &receipt,
                    ));
                    AdapterSdkReport::LongTermMutate(Box::new(report))
                }
                Ok(MemoryMutationExecution::Replayed { receipt }) => {
                    return Ok(AdapterResponse::Replayed {
                        request_id,
                        audit_id,
                        mutation_operation_id: operation_id.to_string(),
                        receipt: AdapterMutationReceiptV1::from_operation_id(
                            operation_id,
                            &receipt,
                        ),
                    });
                }
                Ok(MemoryMutationExecution::Rejected { report }) => {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::RuntimeRejected,
                        reason: report.reason,
                    });
                }
                Err(error) if error.class() == Some(ErrorClass::Conflict) => {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::MutationOperationConflict,
                        reason: "mutation_operation_id is already committed for a different intent"
                            .to_string(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        AdapterCommand::LongTermPolicyList(request) => AdapterSdkReport::LongTermPolicyList(
            Box::new(runtime.list_memory_governance_policies(request)?),
        ),
        AdapterCommand::LongTermPolicyDetail(request) => AdapterSdkReport::LongTermPolicyDetail(
            Box::new(runtime.get_memory_governance_policy(request)?),
        ),
        AdapterCommand::EvidenceDocumentList(request) => AdapterSdkReport::EvidenceDocumentList(
            Box::new(runtime.list_evidence_documents(request)?),
        ),
        AdapterCommand::EvidenceDocumentReplaceLogical(request) => {
            AdapterSdkReport::EvidenceDocumentReplaceLogical(Box::new(
                runtime.replace_logical_evidence_document(*request)?,
            ))
        }
        AdapterCommand::LongTermPolicy(request) => {
            let operation_id = mutation_operation_id
                .as_deref()
                .expect("V2 durable mutation identity validated before dispatch");
            match runtime.mutate_memory_governance_policy(operation_id, request) {
                Ok(MemoryMutationExecution::Committed { report, receipt }) => {
                    committed_receipt = Some(AdapterMutationReceiptV1::from_operation_id(
                        operation_id,
                        &receipt,
                    ));
                    AdapterSdkReport::LongTermPolicy(Box::new(report))
                }
                Ok(MemoryMutationExecution::Replayed { receipt }) => {
                    return Ok(AdapterResponse::Replayed {
                        request_id,
                        audit_id,
                        mutation_operation_id: operation_id.to_string(),
                        receipt: AdapterMutationReceiptV1::from_operation_id(
                            operation_id,
                            &receipt,
                        ),
                    });
                }
                Ok(MemoryMutationExecution::Rejected { report }) => {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::RuntimeRejected,
                        reason: report.reason,
                    });
                }
                Err(error)
                    if error.class() == Some(ErrorClass::Conflict)
                        && error.stage() == "memory_mutation_receipt_replay" =>
                {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::MutationOperationConflict,
                        reason: "mutation_operation_id is already committed for a different intent"
                            .to_string(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        AdapterCommand::TranscriptAttrWrite(request) => AdapterSdkReport::TranscriptAttrWrite(
            Box::new(runtime.record_transcript_attrs(request)?),
        ),
        AdapterCommand::ListConversations(args) => AdapterSdkReport::ListConversations(Box::new(
            args.execute(runtime, transport, authenticated)?,
        )),
        AdapterCommand::QueryTranscriptTimeline(args) => AdapterSdkReport::QueryTranscriptTimeline(
            Box::new(args.execute(runtime, transport, authenticated)?),
        ),
        AdapterCommand::SearchTranscripts(args) => AdapterSdkReport::SearchTranscripts(Box::new(
            args.execute(runtime, transport, authenticated)?,
        )),
        AdapterCommand::CompactConversation(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            let request = args.into_request(runtime, id)?;
            let result = match runtime.compact_conversation(request) {
                Ok(report) => report,
                Err(error)
                    if error.class() == Some(ErrorClass::Conflict)
                        && matches!(
                            error.stage(),
                            "memory_mutation_receipt_replay" | "memory_mutation_operation_conflict"
                        ) =>
                {
                    return Ok(AdapterResponse::Rejected {
                        request_id,
                        audit_id,
                        error_key: AdapterErrorKey::MutationOperationConflict,
                        reason: "mutation operation already identifies a different intent".into(),
                    });
                }
                Err(error) => return Err(error),
            };
            let receipt = AdapterMutationReceiptV1::from_operation_id(id, &result.receipt);
            if result.replayed {
                return Ok(AdapterResponse::Replayed {
                    request_id,
                    audit_id,
                    mutation_operation_id: id.into(),
                    receipt,
                });
            }
            committed_receipt = Some(receipt);
            AdapterSdkReport::CompactConversation(Box::new(result))
        }
        AdapterCommand::CreateConversation(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::CreateConversation(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::UpdateConversationMeta(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::UpdateConversationMeta(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::BeginTurn(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::BeginTurn(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::AppendTurnItems(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::AppendTurnItems(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::FinishTurn(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::FinishTurn(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::RecordWorkMilestone(args) => {
            let id = mutation_operation_id
                .as_deref()
                .expect("V2 durable operation was admitted");
            match finish_v32_durable(
                args.execute(runtime, id),
                id,
                &request_id,
                &audit_id,
                |report| AdapterSdkReport::RecordWorkMilestone(Box::new(report)),
            )? {
                V32DispatchStep::Committed(report, receipt) => {
                    committed_receipt = Some(receipt);
                    report
                }
                V32DispatchStep::Response(resp) => return Ok(resp),
            }
        }
        AdapterCommand::ReadTurnItemsPage(args) => AdapterSdkReport::ReadTurnItemsPage(Box::new(
            args.execute(runtime, transport, authenticated)?,
        )),
        AdapterCommand::ReadTranscriptBlob(args) => AdapterSdkReport::ReadTranscriptBlob(Box::new(
            args.execute(runtime, transport, authenticated)?,
        )),
        AdapterCommand::ExportTranscript(args) => {
            AdapterSdkReport::ExportTranscript(Box::new(args.execute(runtime)?))
        }
        AdapterCommand::Capabilities => AdapterSdkReport::Capabilities(Box::new(
            AdapterCapabilityReportV2::for_runtime(runtime),
        )),
        AdapterCommand::Close(request) => {
            AdapterSdkReport::Close(Box::new(runtime.close(request)?))
        }
    };

    Ok(AdapterResponse::Accepted {
        request_id,
        audit_id,
        report,
        receipt: committed_receipt,
    })
}

enum V32DispatchStep {
    Committed(AdapterSdkReport, AdapterMutationReceiptV1),
    Response(AdapterResponse<AdapterSdkReport>),
}

fn finish_v32_durable<T>(
    result: Result<bm_sdk::V32DurableMutationExecution<T>>,
    operation_id: &str,
    request_id: &str,
    audit_id: &str,
    wrap: impl FnOnce(T) -> AdapterSdkReport,
) -> Result<V32DispatchStep> {
    let exec = match result {
        Ok(exec) => exec,
        Err(error)
            if error.class() == Some(ErrorClass::Conflict)
                && matches!(
                    error.stage(),
                    "memory_mutation_receipt_replay" | "memory_mutation_operation_conflict"
                ) =>
        {
            return Ok(V32DispatchStep::Response(AdapterResponse::Rejected {
                request_id: request_id.to_string(),
                audit_id: audit_id.to_string(),
                error_key: AdapterErrorKey::MutationOperationConflict,
                reason: "mutation operation already identifies a different intent".into(),
            }));
        }
        Err(error) => return Err(error),
    };
    let receipt = AdapterMutationReceiptV1::from_operation_id(operation_id, &exec.receipt);
    if exec.replayed {
        return Ok(V32DispatchStep::Response(AdapterResponse::Replayed {
            request_id: request_id.to_string(),
            audit_id: audit_id.to_string(),
            mutation_operation_id: operation_id.to_string(),
            receipt,
        }));
    }
    let report = exec.report.ok_or_else(|| {
        bm_sdk::Error::config(
            "adapter_v32_dispatch",
            "committed durable op missing report",
        )
    })?;
    Ok(V32DispatchStep::Committed(wrap(report), receipt))
}
