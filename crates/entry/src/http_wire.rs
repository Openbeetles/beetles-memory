use std::fmt::Write as _;
use std::io::{self, Write};
use std::net::Shutdown;

use crate::EntryAcceptedTcpStream;

pub const fn http_reason_phrase(status_code: u16) -> &'static str {
    match status_code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntryHttpResponse<'a> {
    pub status_code: u16,
    pub content_type: Option<&'a str>,
    pub budget_report_id: Option<&'a str>,
    pub body: &'a [u8],
}

impl<'a> EntryHttpResponse<'a> {
    pub const fn json(status_code: u16, body: &'a [u8]) -> Self {
        Self {
            status_code,
            content_type: Some("application/json"),
            budget_report_id: None,
            body,
        }
    }

    pub const fn empty(status_code: u16) -> Self {
        Self {
            status_code,
            content_type: None,
            budget_report_id: None,
            body: &[],
        }
    }

    pub const fn with_content_type(mut self, content_type: Option<&'a str>) -> Self {
        self.content_type = content_type;
        self
    }

    pub const fn with_budget_report_id(mut self, budget_report_id: Option<&'a str>) -> Self {
        self.budget_report_id = budget_report_id;
        self
    }
}

pub fn write_http_response(
    stream: &mut impl Write,
    response: EntryHttpResponse<'_>,
) -> io::Result<()> {
    let reason = http_reason_phrase(response.status_code);
    let mut head = String::with_capacity(160);
    let _ = write!(head, "HTTP/1.1 {} {}\r\n", response.status_code, reason);
    if let Some(content_type) = response.content_type.filter(|ct| !ct.is_empty()) {
        let _ = write!(head, "content-type: {content_type}\r\n");
    }
    let _ = write!(head, "content-length: {}\r\n", response.body.len());
    if let Some(report_id) = response.budget_report_id.filter(|id| !id.is_empty()) {
        let _ = write!(head, "x-bm-runtime-budget-report-id: {report_id}\r\n");
    }
    head.push_str("connection: close\r\n\r\n");
    let mut frame = Vec::with_capacity(head.len().saturating_add(response.body.len()));
    frame.extend_from_slice(head.as_bytes());
    frame.extend_from_slice(response.body);
    stream.write_all(&frame)?;
    stream.flush()
}

pub fn write_http_rejection_and_close(
    stream: &mut EntryAcceptedTcpStream,
    response: EntryHttpResponse<'_>,
) -> io::Result<()> {
    write_http_response(stream, response)?;
    stream.shutdown(Shutdown::Write)?;
    stream.discard_currently_buffered_input()
}

/// Writes an HTTP/1.1 streaming response head in a single `write_all` without flushing.
pub fn write_http_streaming_head(
    stream: &mut impl Write,
    status_code: u16,
    content_type: &str,
) -> io::Result<()> {
    let headers = format!(
        "HTTP/1.1 {} {}\r\ncontent-type: {}\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
        status_code,
        http_reason_phrase(status_code),
        content_type
    );
    stream.write_all(headers.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_phrase_covers_wire_codes_and_never_defaults_to_ok() {
        assert_eq!(http_reason_phrase(200), "OK");
        assert_eq!(http_reason_phrase(202), "Accepted");
        assert_eq!(http_reason_phrase(400), "Bad Request");
        assert_eq!(http_reason_phrase(409), "Conflict");
        assert_eq!(http_reason_phrase(413), "Payload Too Large");
        assert_eq!(http_reason_phrase(422), "Unprocessable Entity");
        assert_eq!(http_reason_phrase(429), "Too Many Requests");
        assert_eq!(http_reason_phrase(500), "Internal Server Error");
        assert_eq!(http_reason_phrase(502), "Bad Gateway");
        assert_eq!(http_reason_phrase(503), "Service Unavailable");
        assert_eq!(http_reason_phrase(504), "Gateway Timeout");
        assert_eq!(http_reason_phrase(999), "Unknown");
        assert_ne!(http_reason_phrase(999), "OK");
    }

    #[test]
    fn write_http_response_formats_optional_headers_precisely() {
        let mut out = Vec::new();
        write_http_response(
            &mut out,
            EntryHttpResponse::json(502, br#"{"error":"bad"}"#)
                .with_budget_report_id(Some("rtb-v2-test")),
        )
        .expect("write 502");
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "HTTP/1.1 502 Bad Gateway\r\ncontent-type: application/json\r\ncontent-length: 15\r\nx-bm-runtime-budget-report-id: rtb-v2-test\r\nconnection: close\r\n\r\n{\"error\":\"bad\"}"
        );

        let mut empty_out = Vec::new();
        write_http_response(
            &mut empty_out,
            EntryHttpResponse::empty(202).with_budget_report_id(Some("rtb-v2-empty")),
        )
        .expect("write 202");
        assert_eq!(
            String::from_utf8(empty_out).unwrap(),
            "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nx-bm-runtime-budget-report-id: rtb-v2-empty\r\nconnection: close\r\n\r\n"
        );
    }

    #[test]
    fn write_http_streaming_head_uses_single_write_without_flush() {
        struct CountingWriter {
            writes: usize,
            flushes: usize,
            bytes: Vec<u8>,
        }
        impl Write for CountingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }
        let mut writer = CountingWriter {
            writes: 0,
            flushes: 0,
            bytes: Vec::new(),
        };
        write_http_streaming_head(&mut writer, 200, "text/event-stream").expect("stream head");
        assert_eq!(writer.writes, 1);
        assert_eq!(writer.flushes, 0);
        assert_eq!(
            String::from_utf8(writer.bytes).unwrap(),
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n"
        );
    }
}
