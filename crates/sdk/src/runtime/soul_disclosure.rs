//! A verified Soul snapshot can lose its authority after planning, even when
//! the subject remains mounted. Bind every model call and every network attempt
//! to the observed head and to any turn not yet in the committed manifest.
use super::super::{
    planning_soul_stores::SubjectSoulAutonomousPlanningBase, MemoryRuntime, SubjectSoulStoreFailure,
};
use super::super::{PostTurnGovernanceJob, SubjectSoulStoreFailureStage};
use bm_core::llm::{
    LlmClient, LlmHttpClient, LlmModelCompat, LlmResponse, Message, StreamProgressFn,
    ToolChoicePolicy, ToolSpec,
};
use bm_core::memory::{SubjectSoulExpectedStateV1, SubjectSoulSourceRefV1, TranscriptTurnRecord};
use bm_core::{Error, Result};

const STAGE: &str = "post_turn.soul_egress";

pub(crate) struct AuthorizedModel<'a> {
    runtime: &'a MemoryRuntime,
    model: &'a (dyn LlmClient + Send + Sync),
    expected: Option<SubjectSoulExpectedStateV1>,
    job: Option<&'a PostTurnGovernanceJob>,
    turn: Option<(&'a TranscriptTurnRecord, SubjectSoulSourceRefV1)>,
}

impl<'a> AuthorizedModel<'a> {
    pub(crate) fn mounted(
        runtime: &'a MemoryRuntime,
        model: &'a (dyn LlmClient + Send + Sync),
    ) -> Self {
        Self {
            runtime,
            model,
            expected: None,
            job: None,
            turn: None,
        }
    }

    pub(crate) fn for_soul(
        runtime: &'a MemoryRuntime,
        model: &'a (dyn LlmClient + Send + Sync),
        base: &SubjectSoulAutonomousPlanningBase,
        turn: Option<&'a TranscriptTurnRecord>,
    ) -> Result<Self> {
        let expected = base
            .verified
            .turn_source_admission()
            .map_err(SubjectSoulStoreFailure::into_store_error)?
            .map(|a| a.basis);
        let turn = turn
            .map(|record| {
                SubjectSoulSourceRefV1::from_transcript(record).map(|source| (record, source))
            })
            .transpose()
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        Ok(Self {
            runtime,
            model,
            expected,
            job: None,
            turn,
        })
    }

    pub(in crate::runtime) fn with_job(mut self, job: &'a PostTurnGovernanceJob) -> Self {
        self.job = Some(job);
        self
    }

    pub(in crate::runtime) fn cognition_chat(
        &self,
        http: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        before_send: &dyn Fn(&str) -> Result<()>,
    ) -> Result<LlmResponse> {
        self.check()?;
        // A provider may catch a transport error and return a fallback reply.
        // A denied disclosure invalidates the whole inference, including retries.
        let mut denied = false;
        let response = self.model.chat(
            &mut AuthorizedHttp {
                http,
                check: &mut |url| {
                    if denied {
                        return Err(Error::conflict(STAGE, "disclosure denied"));
                    }
                    let result = before_send(url).and_then(|_| self.check());
                    denied = result.is_err();
                    result
                },
            },
            system,
            messages,
            (!tools.is_empty()).then_some(tools),
            ToolChoicePolicy::Auto,
        );
        if denied {
            return Err(Error::conflict(STAGE, "disclosure denied"));
        }
        response
    }

    pub(in crate::runtime) fn check(&self) -> Result<()> {
        if let Some(job) = self.job {
            let store = self
                .runtime
                .config
                .store_platform
                .as_ref()
                .ok_or_else(|| Error::config_code(STAGE, "missing_store"))?;
            self.runtime
                .ensure_governance_disclosure_authority(store, job)?;
            self.runtime.revalidate_method_extraction_egress(job)?;
        } else {
            self.runtime.ensure_subject_authority()?;
        }
        if let Some((record, source)) = &self.turn {
            let current = self
                .runtime
                .config
                .platform
                .conversation_transcript_store()
                .get_turn(&record.key, &record.subject, &record.turn_id)?;
            if !current
                .as_ref()
                .is_some_and(|r| source.matches_transcript(r))
            {
                return Err(Error::conflict(
                    STAGE,
                    "Soul turn changed before disclosure",
                ));
            }
        }
        if let Some(expected) = &self.expected {
            let current = self
                .runtime
                .read_subject_soul_autonomous_planning_base(STAGE)?;
            let actual = current
                .verified
                .turn_source_admission()
                .map_err(SubjectSoulStoreFailure::into_store_error)?;
            if actual.as_ref().map(|a| &a.basis) != Some(expected) {
                return Err(Error::conflict(
                    SubjectSoulStoreFailureStage::ExpectedState.as_str(),
                    "Soul source read changed before disclosure",
                ));
            }
        }
        Ok(())
    }
}

impl LlmClient for AuthorizedModel<'_> {
    fn model_compat(&self) -> LlmModelCompat {
        self.model.model_compat()
    }
    fn chat(
        &self,
        http: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: Option<&[ToolSpec]>,
        choice: ToolChoicePolicy,
    ) -> Result<LlmResponse> {
        self.check()?;
        self.model.chat(
            &mut AuthorizedHttp {
                http,
                check: &mut |_| self.check(),
            },
            system,
            messages,
            tools,
            choice,
        )
    }
    fn chat_with_progress(
        &self,
        http: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        tools: Option<&[ToolSpec]>,
        choice: ToolChoicePolicy,
        progress: StreamProgressFn<'_>,
    ) -> Result<LlmResponse> {
        self.check()?;
        self.model.chat_with_progress(
            &mut AuthorizedHttp {
                http,
                check: &mut |_| self.check(),
            },
            system,
            messages,
            tools,
            choice,
            progress,
        )
    }
}
struct AuthorizedHttp<'a> {
    http: &'a mut dyn LlmHttpClient,
    check: &'a mut dyn FnMut(&str) -> Result<()>,
}
impl LlmHttpClient for AuthorizedHttp<'_> {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(u16, bm_core::platform::ResponseBody)> {
        (self.check)(url)?;
        self.http.do_post(url, headers, body)
    }
    fn do_post_streaming(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_response_bytes: Option<usize>,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<u16> {
        (self.check)(url)?;
        self.http
            .do_post_streaming(url, headers, body, max_response_bytes, on_chunk)
    }
    fn reset_connection_for_retry(&mut self) {
        self.http.reset_connection_for_retry()
    }
}
