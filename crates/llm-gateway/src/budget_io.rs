#[cfg(feature = "client-reqwest-no-tls-provider")]
use std::io::Read;
use std::io::{self, Write};
#[cfg(feature = "client-reqwest-no-tls-provider")]
use std::io::{BufRead, BufReader};

use bm_sdk::{LlmGatewayBudget, RuntimeBudgetReport};
use serde_json::Value;

use crate::{GatewayError, Result};

#[cfg(feature = "client-reqwest-no-tls-provider")]
pub(crate) fn ensure_rustls_crypto_provider() -> Result<()> {
    #[cfg(all(feature = "tls-ring", not(feature = "tls-aws-lc")))]
    {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Ok(())
    }
    #[cfg(feature = "tls-aws-lc")]
    {
        Ok(())
    }
    #[cfg(not(any(feature = "tls-ring", feature = "tls-aws-lc")))]
    {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            return Err(GatewayError::upstream_unavailable(
                "no rustls crypto provider is installed; enable `tls-ring` or `tls-aws-lc`, or install a process default rustls::crypto::CryptoProvider",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayUpstreamResponseBudget {
    report_id: String,
    limits: LlmGatewayBudget,
}

impl GatewayUpstreamResponseBudget {
    pub fn from_report(report: &RuntimeBudgetReport) -> Self {
        Self {
            report_id: report.report_id.clone(),
            limits: report.llm_gateway_budget,
        }
    }

    pub fn report_id(&self) -> &str {
        &self.report_id
    }

    pub const fn limits(&self) -> LlmGatewayBudget {
        self.limits
    }

    pub(crate) fn assert_report(
        &self,
        report: &RuntimeBudgetReport,
        stage: &'static str,
    ) -> Result<()> {
        if self.report_id == report.report_id {
            Ok(())
        } else {
            Err(GatewayError::runtime_unavailable(format!(
                "runtime budget report changed inside gateway request at {stage}"
            )))
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum StreamProtocol {
    Sse,
    Ndjson,
}

// Both the upstream reader and maintenance must see exactly the same SSE
// boundaries. CR dispatches immediately; a subsequent LF only extends that
// terminator's wire length, even across reads.
#[derive(Default)]
pub(crate) struct SseFraming {
    after_cr: bool,
    line_ended: bool,
    event_ended: bool,
    line_bytes: usize,
    event_bytes: usize,
    events: usize,
}

#[derive(PartialEq, Eq)]
pub(crate) enum SsePart {
    Data,
    LineEnd,
    EventEnd,
    Continuation,
}

impl SseFraming {
    pub(crate) fn push(&mut self, byte: u8) -> SsePart {
        let continuation = self.after_cr && byte == b'\n';
        self.after_cr = byte == b'\r';
        if continuation {
            self.line_bytes += 1;
            self.event_bytes += 1;
            return SsePart::Continuation;
        }
        if self.line_ended {
            self.line_bytes = 0;
        }
        if self.event_ended {
            self.event_bytes = 0;
        }
        self.line_ended = matches!(byte, b'\r' | b'\n');
        self.event_ended = self.line_ended && self.line_bytes == 0;
        self.line_bytes += 1;
        self.event_bytes += 1;
        if self.event_bytes == 1 {
            self.events += 1;
        }
        if self.event_ended {
            SsePart::EventEnd
        } else if self.line_ended {
            SsePart::LineEnd
        } else {
            SsePart::Data
        }
    }

    fn push_bounded(&mut self, byte: u8, limits: &LlmGatewayBudget) -> Result<SsePart> {
        let part = self.push(byte);
        if self.line_bytes > limits.stream_chunk_max_bytes {
            return Err(response_budget_error("SSE line"));
        }
        if self.event_bytes > limits.stream_event_max_bytes {
            return Err(response_budget_error("SSE event"));
        }
        if self.events > limits.stream_max_events {
            return Err(response_budget_error("cumulative stream events"));
        }
        Ok(part)
    }
}

pub(crate) struct StreamBudgetTracker {
    budget: GatewayUpstreamResponseBudget,
    protocol: StreamProtocol,
    response_bytes: usize,
    sse: SseFraming,
    ndjson_line_bytes: usize,
    events: usize,
}

impl StreamBudgetTracker {
    pub(crate) fn new(budget: GatewayUpstreamResponseBudget, protocol: StreamProtocol) -> Self {
        Self {
            budget,
            protocol,
            response_bytes: 0,
            sse: SseFraming::default(),
            ndjson_line_bytes: 0,
            events: 0,
        }
    }

    pub(crate) fn observe_chunk(&mut self, chunk: &str) -> Result<()> {
        let limits = self.budget.limits;
        self.response_bytes = self
            .response_bytes
            .checked_add(chunk.len())
            .filter(|total| *total <= limits.response_body_max_bytes)
            .ok_or_else(|| response_budget_error("cumulative response body"))?;
        if matches!(self.protocol, StreamProtocol::Sse) {
            for byte in chunk.bytes() {
                self.sse.push_bounded(byte, &limits)?;
            }
            return Ok(());
        }
        for segment in chunk.as_bytes().split_inclusive(|byte| *byte == b'\n') {
            if segment.is_empty() {
                continue;
            }
            if self.ndjson_line_bytes == 0 {
                self.events = self
                    .events
                    .checked_add(1)
                    .filter(|events| *events <= limits.stream_max_events)
                    .ok_or_else(|| response_budget_error("cumulative stream events"))?;
            }
            self.ndjson_line_bytes = self
                .ndjson_line_bytes
                .checked_add(segment.len())
                .ok_or_else(|| response_budget_error("NDJSON line"))?;
            if self.ndjson_line_bytes > limits.stream_chunk_max_bytes {
                return Err(response_budget_error("NDJSON line"));
            }
            if self.ndjson_line_bytes > limits.stream_event_max_bytes {
                return Err(response_budget_error("stream event"));
            }
            if segment.ends_with(b"\n") {
                self.ndjson_line_bytes = 0;
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_json(value: &Value, budget: &GatewayUpstreamResponseBudget) -> Result<()> {
    let limit = budget
        .limits
        .buffered_json_max_bytes
        .min(budget.limits.response_body_max_bytes);
    serde_json::to_writer(BoundedWriteCounter::new(limit), value)
        .map_err(|_| response_budget_error("buffered JSON"))
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
pub(crate) fn bounded_json_request(
    builder: reqwest::blocking::RequestBuilder,
    value: &Value,
    budget: &GatewayUpstreamResponseBudget,
) -> Result<reqwest::blocking::RequestBuilder> {
    validate_json(value, budget)?;
    let body = serde_json::to_vec(value)
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
    Ok(builder
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body))
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
pub(crate) fn read_bounded_json(
    mut response: reqwest::blocking::Response,
    budget: &GatewayUpstreamResponseBudget,
) -> Result<Value> {
    let declared_length = response.content_length();
    read_bounded_json_body(&mut response, declared_length, budget)
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
fn read_bounded_json_body(
    reader: &mut impl Read,
    declared_length: Option<u64>,
    budget: &GatewayUpstreamResponseBudget,
) -> Result<Value> {
    let limit = budget
        .limits
        .buffered_json_max_bytes
        .min(budget.limits.response_body_max_bytes);
    if declared_length.is_some_and(|content_length| content_length > limit as u64) {
        return Err(response_budget_error("buffered JSON"));
    }
    let read_limit = limit.checked_add(1).ok_or_else(|| {
        GatewayError::runtime_unavailable("runtime JSON response budget cannot be bounded")
    })?;
    let capacity = declared_length
        .and_then(|length| usize::try_from(length).ok())
        .unwrap_or_default()
        .min(limit);
    let mut bytes = Vec::with_capacity(capacity);
    reader
        .by_ref()
        .take(read_limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
    if bytes.len() > limit {
        return Err(response_budget_error("buffered JSON"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))
}

struct BoundedWriteCounter {
    written: usize,
    limit: usize,
}

impl BoundedWriteCounter {
    const fn new(limit: usize) -> Self {
        Self { written: 0, limit }
    }
}

impl Write for BoundedWriteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .written
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("JSON byte count overflow"))?;
        if next > self.limit {
            return Err(io::Error::other("JSON byte limit exceeded"));
        }
        self.written = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
pub(crate) struct BoundedStreamReader<R> {
    reader: BufReader<R>,
    budget: GatewayUpstreamResponseBudget,
    response_bytes: usize,
    sse: SseFraming,
    events: usize,
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl<R: Read> BoundedStreamReader<R> {
    pub(crate) fn new(reader: R, budget: GatewayUpstreamResponseBudget) -> Self {
        Self {
            reader: BufReader::new(reader),
            budget,
            response_bytes: 0,
            sse: SseFraming::default(),
            events: 0,
        }
    }

    pub(crate) fn next_sse_event(&mut self) -> Result<Option<String>> {
        let limits = &self.budget.limits;
        let mut event = Vec::new();
        loop {
            let available = self
                .reader
                .fill_buf()
                .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
            if available.is_empty() {
                return if event.is_empty() {
                    Ok(None)
                } else {
                    decode_stream_item(event)
                };
            }
            let mut take = 0;
            let mut ended = false;
            for &byte in available {
                if ended && !(self.sse.after_cr && byte == b'\n') {
                    break;
                }
                if self.response_bytes >= limits.response_body_max_bytes {
                    return Err(response_budget_error("cumulative response body"));
                }
                self.response_bytes += 1;
                take += 1;
                ended |= self.sse.push_bounded(byte, limits)? == SsePart::EventEnd;
            }
            event.extend_from_slice(&available[..take]);
            self.reader.consume(take);
            if ended {
                return decode_stream_item(event);
            }
        }
    }

    pub(crate) fn next_ndjson_line(&mut self) -> Result<Option<String>> {
        let limit = self
            .budget
            .limits
            .stream_chunk_max_bytes
            .min(self.budget.limits.stream_event_max_bytes);
        let Some(line) = self.read_bounded_line(limit)? else {
            return Ok(None);
        };
        self.finish_event()?;
        decode_stream_item(line)
    }

    fn read_bounded_line(&mut self, limit: usize) -> Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            let available = self
                .reader
                .fill_buf()
                .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
            if available.is_empty() {
                return if line.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(line))
                };
            }
            let take = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |index| index + 1);
            let line_bytes = line
                .len()
                .checked_add(take)
                .filter(|bytes| *bytes <= limit)
                .ok_or_else(|| response_budget_error("stream line"))?;
            let response_bytes = self
                .response_bytes
                .checked_add(take)
                .filter(|bytes| *bytes <= self.budget.limits.response_body_max_bytes)
                .ok_or_else(|| response_budget_error("cumulative response body"))?;
            let ended = available[take - 1] == b'\n';
            line.reserve(line_bytes - line.len());
            line.extend_from_slice(&available[..take]);
            self.reader.consume(take);
            self.response_bytes = response_bytes;
            if ended {
                return Ok(Some(line));
            }
        }
    }

    fn finish_event(&mut self) -> Result<()> {
        self.events = self
            .events
            .checked_add(1)
            .filter(|events| *events <= self.budget.limits.stream_max_events)
            .ok_or_else(|| response_budget_error("cumulative stream events"))?;
        Ok(())
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
fn decode_stream_item(bytes: Vec<u8>) -> Result<Option<String>> {
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))
}

pub(crate) fn response_budget_error(kind: &str) -> GatewayError {
    GatewayError::upstream_unavailable(format!("{kind} exceeds pinned LLM gateway response budget"))
}

#[cfg(all(test, feature = "client-reqwest-no-tls-provider"))]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn budget(
        json: usize,
        line: usize,
        event: usize,
        events: usize,
        total: usize,
    ) -> GatewayUpstreamResponseBudget {
        GatewayUpstreamResponseBudget {
            report_id: "test-report".to_string(),
            limits: LlmGatewayBudget {
                runtime_cache_max_runtimes: 1,
                projection_render_max_chars: 1,
                recent_messages_limit: 1,
                maintenance_user_max_chars: 1,
                maintenance_reply_max_chars: 1,
                buffered_json_max_bytes: json,
                stream_chunk_max_bytes: line,
                stream_event_max_bytes: event,
                stream_max_events: events,
                response_body_max_bytes: total,
            },
        }
    }

    #[test]
    fn json_counter_accepts_exact_and_rejects_plus_one() {
        validate_json(&serde_json::json!(0), &budget(1, 1, 1, 1, 1)).expect("exact JSON");
        assert!(validate_json(&serde_json::json!([0]), &budget(1, 1, 1, 1, 1)).is_err());
    }

    #[test]
    fn json_reader_accepts_exact_and_rejects_declared_or_streamed_plus_one() {
        let response_budget = budget(1, 1, 1, 1, 1);
        let mut exact = Cursor::new(b"0");
        assert_eq!(
            read_bounded_json_body(&mut exact, Some(1), &response_budget).expect("exact JSON"),
            serde_json::json!(0)
        );

        let mut declared = Cursor::new(b"0");
        assert!(read_bounded_json_body(&mut declared, Some(2), &response_budget).is_err());

        let mut streamed = Cursor::new(b"00");
        assert!(read_bounded_json_body(&mut streamed, None, &response_budget).is_err());
    }

    #[test]
    fn sse_reader_counts_wire_bytes_across_cr_and_split_crlf() {
        let input = b"a\r\rb\r\n\r\n";
        for capacity in 1..=input.len() {
            let mut stream = BoundedStreamReader::new(Cursor::new(input), budget(1, 3, 5, 2, 8));
            stream.reader = BufReader::with_capacity(capacity, Cursor::new(input));
            let mut wire = stream.next_sse_event().unwrap().unwrap();
            assert_eq!(wire, "a\r\r");
            while let Some(chunk) = stream.next_sse_event().unwrap() {
                wire.push_str(&chunk);
            }
            assert_eq!(wire.as_bytes(), input);
        }
    }

    #[test]
    fn sse_reader_accepts_exact_boundaries_and_rejects_each_plus_one() {
        let mut exact =
            BoundedStreamReader::new(Cursor::new(b"ab\n\na\n\n"), budget(1, 3, 4, 2, 7));
        assert_eq!(
            exact.next_sse_event().expect("first"),
            Some("ab\n\n".into())
        );
        assert_eq!(
            exact.next_sse_event().expect("second"),
            Some("a\n\n".into())
        );
        assert_eq!(exact.next_sse_event().expect("end"), None);

        let mut line = BoundedStreamReader::new(Cursor::new(b"abc\n\n"), budget(1, 3, 8, 1, 8));
        assert!(line.next_sse_event().is_err());
        let mut event = BoundedStreamReader::new(Cursor::new(b"abc\n\n"), budget(1, 4, 4, 1, 8));
        assert!(event.next_sse_event().is_err());
        let mut total = BoundedStreamReader::new(Cursor::new(b"ab\n\n"), budget(1, 3, 4, 1, 3));
        assert!(total.next_sse_event().is_err());
        let mut events =
            BoundedStreamReader::new(Cursor::new(b"a\n\nb\n\n"), budget(1, 2, 3, 1, 6));
        assert!(events.next_sse_event().expect("first").is_some());
        assert!(events.next_sse_event().is_err());
    }

    #[test]
    fn ndjson_reader_accepts_exact_boundaries_and_rejects_each_plus_one() {
        let mut exact = BoundedStreamReader::new(Cursor::new(b"0\n1\n"), budget(1, 2, 2, 2, 4));
        assert_eq!(exact.next_ndjson_line().expect("first"), Some("0\n".into()));
        assert_eq!(
            exact.next_ndjson_line().expect("second"),
            Some("1\n".into())
        );
        assert_eq!(exact.next_ndjson_line().expect("end"), None);

        let mut line = BoundedStreamReader::new(Cursor::new(b"00\n"), budget(1, 2, 3, 1, 3));
        assert!(line.next_ndjson_line().is_err());
        let mut total = BoundedStreamReader::new(Cursor::new(b"0\n1\n"), budget(1, 2, 2, 2, 3));
        assert!(total.next_ndjson_line().expect("first").is_some());
        assert!(total.next_ndjson_line().is_err());
        let mut events = BoundedStreamReader::new(Cursor::new(b"0\n1\n"), budget(1, 2, 2, 1, 4));
        assert!(events.next_ndjson_line().expect("first").is_some());
        assert!(events.next_ndjson_line().is_err());
    }

    #[test]
    fn stream_budget_tracker_rejects_cross_chunk_ndjson_line_overflow_and_counts_multiline_events()
    {
        let mut tracker = StreamBudgetTracker::new(budget(1, 5, 5, 2, 64), StreamProtocol::Ndjson);
        tracker
            .observe_chunk("abc")
            .expect("3-byte partial NDJSON line fits");
        assert!(
            tracker.observe_chunk("def\n").is_err(),
            "combined 7-byte cross-chunk NDJSON line must exceed 5-byte limit"
        );

        let mut multiline =
            StreamBudgetTracker::new(budget(1, 8, 8, 2, 64), StreamProtocol::Ndjson);
        multiline
            .observe_chunk("1\n2\n")
            .expect("2 lines in one chunk fits stream_max_events=2");
        assert!(
            multiline.observe_chunk("3\n").is_err(),
            "3rd NDJSON line must exceed stream_max_events=2"
        );
    }
}
