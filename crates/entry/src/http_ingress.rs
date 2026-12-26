use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};
use std::time::{Duration, Instant};

use crate::{EntryAcceptedTcpStream, EntryAuthDecision, EntryOperationCapability};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntryHttpIngressLimits {
    pub header_max_bytes: usize,
    pub body_max_bytes: usize,
}

impl EntryHttpIngressLimits {
    pub fn new(
        header_max_bytes: usize,
        body_max_bytes: usize,
    ) -> Result<Self, EntryHttpIngressError> {
        if header_max_bytes < 4 {
            return Err(EntryHttpIngressError::invalid_request(
                "HTTP header budget must fit the header terminator",
            ));
        }
        Ok(Self {
            header_max_bytes,
            body_max_bytes,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryHttpRequestHead {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    content_length: usize,
}

impl EntryHttpRequestHead {
    pub fn method(&self) -> &str {
        &self.method
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn headers(&self) -> &BTreeMap<String, String> {
        &self.headers
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub const fn content_length(&self) -> usize {
        self.content_length
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryAuthorizedHttpRequest {
    head: EntryHttpRequestHead,
    body: Vec<u8>,
    auth: EntryAuthDecision,
}

impl EntryAuthorizedHttpRequest {
    pub fn into_parts(self) -> (EntryHttpRequestHead, Vec<u8>, EntryAuthDecision) {
        (self.head, self.body, self.auth)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryHttpAuthorization {
    decision: EntryAuthDecision,
}

impl EntryHttpAuthorization {
    pub fn require(
        decision: EntryAuthDecision,
        capability: EntryOperationCapability,
    ) -> Result<Self, EntryHttpIngressError> {
        Self::require_all(decision, [capability])
    }

    pub fn require_all(
        decision: EntryAuthDecision,
        capabilities: impl IntoIterator<Item = EntryOperationCapability>,
    ) -> Result<Self, EntryHttpIngressError> {
        if !decision.is_authenticated() {
            return Err(EntryHttpIngressError::unauthorized_decision(decision));
        }
        for capability in capabilities {
            if !decision.allows(capability) {
                return Err(EntryHttpIngressError::forbidden_decision(
                    decision, capability,
                ));
            }
        }
        Ok(Self { decision })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryHttpIngressErrorKind {
    InvalidRequest,
    BadRequest,
    NotFound,
    MethodNotAllowed,
    UnsupportedMediaType,
    PayloadTooLarge,
    Unauthorized,
    Forbidden,
    Io,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryHttpIngressError {
    kind: EntryHttpIngressErrorKind,
    message: String,
    required_capability: Option<EntryOperationCapability>,
    auth_decision: Option<Box<EntryAuthDecision>>,
}

impl EntryHttpIngressError {
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::InvalidRequest, message)
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::BadRequest, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::NotFound, message)
    }

    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::MethodNotAllowed, message)
    }

    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::UnsupportedMediaType, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::Forbidden, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::Unauthorized, message)
    }

    fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(EntryHttpIngressErrorKind::PayloadTooLarge, message)
    }

    fn unauthorized_decision(decision: EntryAuthDecision) -> Self {
        let message = decision
            .rejection_reason()
            .unwrap_or("HTTP authentication failed")
            .to_string();
        Self {
            kind: EntryHttpIngressErrorKind::Unauthorized,
            message,
            required_capability: None,
            auth_decision: Some(Box::new(decision)),
        }
    }

    fn forbidden_decision(
        decision: EntryAuthDecision,
        capability: EntryOperationCapability,
    ) -> Self {
        Self {
            kind: EntryHttpIngressErrorKind::Forbidden,
            message: format!("principal lacks {} capability", capability.as_str()),
            required_capability: Some(capability),
            auth_decision: Some(Box::new(decision)),
        }
    }

    fn io(error: io::Error) -> Self {
        Self::new(EntryHttpIngressErrorKind::Io, error.to_string())
    }

    fn new(kind: EntryHttpIngressErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            required_capability: None,
            auth_decision: None,
        }
    }

    pub const fn kind(&self) -> EntryHttpIngressErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub const fn required_capability(&self) -> Option<EntryOperationCapability> {
        self.required_capability
    }

    pub fn auth_decision(&self) -> Option<&EntryAuthDecision> {
        self.auth_decision.as_deref()
    }
}

impl fmt::Display for EntryHttpIngressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for EntryHttpIngressError {}

pub fn read_http_request_head<R: Read>(
    stream: &mut R,
    limits: EntryHttpIngressLimits,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    read_head(stream, limits)
}

pub fn read_accepted_tcp_http_request_head(
    stream: &mut EntryAcceptedTcpStream,
    limits: EntryHttpIngressLimits,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    read_accepted_tcp_head(stream, limits)
}

pub fn is_loopback_authority(authority: &str) -> bool {
    if authority.is_empty()
        || !authority.is_ascii()
        || authority
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || matches!(byte, b'/' | b'?' | b'#' | b'@'))
    {
        return false;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, suffix)) = rest.split_once(']') else {
            return false;
        };
        if host != "::1" {
            return false;
        }
        return if suffix.is_empty() {
            true
        } else {
            suffix.strip_prefix(':').is_some_and(valid_authority_port)
        };
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host_is_loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    host_is_loopback && port.is_none_or(valid_authority_port)
}

/// Strict loopback origin validation without trimming surrounding whitespace.
///
/// Accepts only exact `http://` or `https://` origins targeting `localhost`,
/// `127.0.0.1`, or `[::1]` with an optional canonical non-zero port.
pub fn is_loopback_origin(origin: &str) -> bool {
    if origin.is_empty()
        || !origin.is_ascii()
        || origin.bytes().any(|byte| byte <= 0x20 || byte == 0x7f)
        || origin.eq_ignore_ascii_case("null")
    {
        return false;
    }
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && is_loopback_authority(authority)
}

pub fn validate_loopback_origin(origin: Option<&str>, host: &str) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if !is_clean_http_header_ascii(origin) || !is_clean_http_header_ascii(host) {
        return false;
    }
    let host = host.trim_matches([' ', '\t']);
    if !is_loopback_authority(host) {
        return false;
    }
    is_loopback_origin(origin.trim_matches([' ', '\t']))
}

pub fn ensure_loopback_host(head: &EntryHttpRequestHead) -> Result<(), EntryHttpIngressError> {
    let host = head.header("host").unwrap_or("");
    if is_clean_http_header_ascii(host) && is_loopback_authority(host.trim_matches([' ', '\t'])) {
        Ok(())
    } else {
        Err(EntryHttpIngressError::forbidden(
            "HTTP Host must be a loopback authority",
        ))
    }
}

pub fn ensure_loopback_origin(head: &EntryHttpRequestHead) -> Result<(), EntryHttpIngressError> {
    if validate_loopback_origin(head.header("origin"), head.header("host").unwrap_or("")) {
        Ok(())
    } else {
        Err(EntryHttpIngressError::forbidden(
            "browser Origin must be a loopback origin targeting a loopback Host",
        ))
    }
}

/// Returns `true` when the HTTP `Content-Type` header media type is
/// `application/json` (case-insensitive), allowing optional parameters such as
/// `; charset=utf-8`.
pub fn is_json_content_type(header_value: &str) -> bool {
    if !is_clean_http_header_ascii(header_value) {
        return false;
    }
    header_value.split(';').next().is_some_and(|media_type| {
        media_type
            .trim_matches([' ', '\t'])
            .eq_ignore_ascii_case("application/json")
    })
}

fn is_clean_http_header_ascii(value: &str) -> bool {
    value.is_ascii()
        && !value
            .bytes()
            .any(|byte| byte == 0x7f || (byte < 0x20 && byte != b'\t'))
}

struct ReadTimeoutRestoreGuard<'a> {
    stream: &'a mut EntryAcceptedTcpStream,
    original: Option<Duration>,
    active: bool,
}

impl<'a> ReadTimeoutRestoreGuard<'a> {
    fn new(
        stream: &'a mut EntryAcceptedTcpStream,
        original: Option<Duration>,
        active: bool,
    ) -> Self {
        Self {
            stream,
            original,
            active,
        }
    }
}

impl Drop for ReadTimeoutRestoreGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.stream.set_read_timeout(self.original);
        }
    }
}

fn effective_read_deadline(stream: &EntryAcceptedTcpStream) -> Option<Instant> {
    stream.read_deadline().or_else(|| {
        stream
            .read_timeout()
            .ok()
            .flatten()
            .and_then(|timeout| Instant::now().checked_add(timeout))
    })
}

fn remaining_until_deadline(deadline: Instant) -> io::Result<Duration> {
    let now = Instant::now();
    if now >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "HTTP read deadline expired",
        ));
    }
    let remaining = deadline.saturating_duration_since(now);
    if remaining < Duration::from_micros(1) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "HTTP read deadline expired",
        ));
    }
    Ok(remaining)
}

/// Reads one HTTP/1.1 request in the only permitted ingress order:
/// bounded head, adapter-selected authentication/capability, then bounded body.
pub fn read_authorized_http_request<F>(
    stream: &mut EntryAcceptedTcpStream,
    limits: EntryHttpIngressLimits,
    authorize: F,
) -> Result<EntryAuthorizedHttpRequest, EntryHttpIngressError>
where
    F: FnOnce(
        &EntryAcceptedTcpStream,
        &EntryHttpRequestHead,
    ) -> Result<EntryHttpAuthorization, EntryHttpIngressError>,
{
    let body_deadline = effective_read_deadline(stream);
    let head = read_accepted_tcp_head_with_deadline(stream, limits, body_deadline)?;
    let authorization = authorize(stream, &head)?;
    if head.content_length == 0 {
        return Ok(EntryAuthorizedHttpRequest {
            head,
            body: Vec::new(),
            auth: authorization.decision,
        });
    }
    let original_timeout = stream.read_timeout().ok().flatten();
    let guard = ReadTimeoutRestoreGuard::new(stream, original_timeout, body_deadline.is_some());
    let mut body = vec![0_u8; head.content_length];
    let mut read_total = 0_usize;
    while read_total < head.content_length {
        if let Some(deadline) = body_deadline {
            let remaining = remaining_until_deadline(deadline).map_err(|error| {
                EntryHttpIngressError::invalid_request(format!("truncated HTTP body: {error}"))
            })?;
            guard
                .stream
                .set_read_timeout(Some(remaining))
                .map_err(|error| {
                    EntryHttpIngressError::invalid_request(format!("truncated HTTP body: {error}"))
                })?;
        }
        match guard.stream.read(&mut body[read_total..]) {
            Ok(0) => {
                return Err(EntryHttpIngressError::invalid_request(
                    "truncated HTTP body: unexpected EOF",
                ));
            }
            Ok(n) => read_total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(EntryHttpIngressError::invalid_request(format!(
                    "truncated HTTP body: {error}"
                )));
            }
        }
    }
    Ok(EntryAuthorizedHttpRequest {
        head,
        body,
        auth: authorization.decision,
    })
}

fn find_header_end_in_chunk(
    acc: &[u8],
    chunk: &[u8],
    max_bytes: usize,
) -> Result<Option<usize>, EntryHttpIngressError> {
    let tail_len = acc.len().min(3);
    let tail = &acc[acc.len() - tail_len..];
    let mut window = [0_u8; 3 + 1024];
    let combined_len = tail_len + chunk.len();
    if combined_len <= window.len() {
        window[..tail_len].copy_from_slice(tail);
        window[tail_len..combined_len].copy_from_slice(chunk);
        if let Some(pos) = window[..combined_len]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
        {
            let consume = pos + 4 - tail_len;
            if acc.len() + consume > max_bytes {
                return Err(EntryHttpIngressError::payload_too_large(
                    "HTTP headers exceed runtime adapter budget",
                ));
            }
            return Ok(Some(consume));
        }
    } else {
        let mut combined = Vec::with_capacity(combined_len);
        combined.extend_from_slice(tail);
        combined.extend_from_slice(chunk);
        if let Some(pos) = combined.windows(4).position(|w| w == b"\r\n\r\n") {
            let consume = pos + 4 - tail_len;
            if acc.len() + consume > max_bytes {
                return Err(EntryHttpIngressError::payload_too_large(
                    "HTTP headers exceed runtime adapter budget",
                ));
            }
            return Ok(Some(consume));
        }
    }
    if acc.len() + chunk.len() >= max_bytes {
        return Err(EntryHttpIngressError::payload_too_large(
            "HTTP headers exceed runtime adapter budget",
        ));
    }
    Ok(None)
}

fn read_accepted_tcp_head(
    stream: &mut EntryAcceptedTcpStream,
    limits: EntryHttpIngressLimits,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    let body_deadline = effective_read_deadline(stream);
    read_accepted_tcp_head_with_deadline(stream, limits, body_deadline)
}

fn read_accepted_tcp_head_with_deadline(
    stream: &mut EntryAcceptedTcpStream,
    limits: EntryHttpIngressLimits,
    body_deadline: Option<Instant>,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    let original_timeout = stream.read_timeout().ok().flatten();
    let header_only_deadline = stream.header_read_timeout().map(|timeout| {
        if timeout.is_zero() {
            Instant::now()
        } else {
            Instant::now()
                .checked_add(timeout)
                .unwrap_or_else(Instant::now)
        }
    });
    let header_deadline = match (header_only_deadline, body_deadline) {
        (Some(header), Some(body)) => Some(header.min(body)),
        (Some(header), None) => Some(header),
        (None, Some(body)) => Some(body),
        (None, None) => None,
    };
    let guard = ReadTimeoutRestoreGuard::new(stream, original_timeout, header_deadline.is_some());
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 1024];
    loop {
        let remaining = limits.header_max_bytes.saturating_sub(bytes.len());
        if remaining == 0 {
            return Err(EntryHttpIngressError::payload_too_large(
                "HTTP headers exceed runtime adapter budget",
            ));
        }
        if let Some(deadline) = header_deadline {
            let timeout = remaining_until_deadline(deadline).map_err(EntryHttpIngressError::io)?;
            guard
                .stream
                .set_read_timeout(Some(timeout))
                .map_err(EntryHttpIngressError::io)?;
        }
        let read_cap = buf.len().min(remaining);
        let peeked = match guard.stream.peek(&mut buf[..read_cap]) {
            Ok(0) => {
                return Err(EntryHttpIngressError::invalid_request(
                    "unexpected EOF while reading HTTP headers",
                ));
            }
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(EntryHttpIngressError::io(err)),
        };
        match find_header_end_in_chunk(&bytes, &buf[..peeked], limits.header_max_bytes)? {
            Some(consume) => {
                guard
                    .stream
                    .read_exact(&mut buf[..consume])
                    .map_err(EntryHttpIngressError::io)?;
                bytes.extend_from_slice(&buf[..consume]);
                return parse_http_head_bytes(&bytes, limits);
            }
            None => {
                guard
                    .stream
                    .read_exact(&mut buf[..peeked])
                    .map_err(EntryHttpIngressError::io)?;
                bytes.extend_from_slice(&buf[..peeked]);
            }
        }
    }
}

fn read_head<R: Read>(
    stream: &mut R,
    limits: EntryHttpIngressLimits,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    let mut bytes = Vec::new();
    let mut byte = [0_u8; 1];
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() == limits.header_max_bytes {
            return Err(EntryHttpIngressError::payload_too_large(
                "HTTP headers exceed runtime adapter budget",
            ));
        }
        let read = stream.read(&mut byte).map_err(EntryHttpIngressError::io)?;
        if read == 0 {
            return Err(EntryHttpIngressError::invalid_request(
                "unexpected EOF while reading HTTP headers",
            ));
        }
        bytes.push(byte[0]);
    }
    parse_http_head_bytes(&bytes, limits)
}

fn parse_http_head_bytes(
    bytes: &[u8],
    limits: EntryHttpIngressLimits,
) -> Result<EntryHttpRequestHead, EntryHttpIngressError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| EntryHttpIngressError::invalid_request(error.to_string()))?;
    let mut lines = text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| EntryHttpIngressError::invalid_request("missing HTTP request line"))?;
    let mut request_parts = request_line.split(' ');
    let method = request_parts
        .next()
        .filter(|value| is_http_token(value))
        .ok_or_else(|| EntryHttpIngressError::invalid_request("invalid HTTP method"))?;
    let target = request_parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| EntryHttpIngressError::invalid_request("missing HTTP request target"))?;
    if !target.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err(EntryHttpIngressError::invalid_request(
            "invalid HTTP request target",
        ));
    }
    if request_parts.next() != Some("HTTP/1.1") || request_parts.next().is_some() {
        return Err(EntryHttpIngressError::invalid_request(
            "request line must use exact HTTP/1.1 framing",
        ));
    }

    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            return Err(EntryHttpIngressError::invalid_request(
                "folded HTTP headers are forbidden",
            ));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| EntryHttpIngressError::invalid_request("malformed HTTP header"))?;
        if !is_http_token(name) {
            return Err(EntryHttpIngressError::invalid_request(
                "invalid HTTP header name",
            ));
        }
        if !is_clean_http_header_ascii(value) {
            return Err(EntryHttpIngressError::invalid_request(
                "invalid HTTP header value",
            ));
        }
        let name = name.to_ascii_lowercase();
        if headers
            .insert(name.clone(), value.trim_matches([' ', '\t']).to_string())
            .is_some()
        {
            return Err(EntryHttpIngressError::invalid_request(format!(
                "duplicate HTTP header: {name}"
            )));
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err(EntryHttpIngressError::invalid_request(
            "HTTP transfer-encoding is forbidden; content-length is required",
        ));
    }
    if headers.get("host").is_none_or(|value| value.is_empty()) {
        return Err(EntryHttpIngressError::invalid_request(
            "HTTP/1.1 Host header is required",
        ));
    }
    let content_length = headers
        .get("content-length")
        .map(|value| parse_content_length(value))
        .transpose()?
        .unwrap_or(0);
    if content_length > limits.body_max_bytes {
        return Err(EntryHttpIngressError::payload_too_large(
            "HTTP body exceeds runtime adapter budget",
        ));
    }
    Ok(EntryHttpRequestHead {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        content_length,
    })
}

fn parse_content_length(value: &str) -> Result<usize, EntryHttpIngressError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(EntryHttpIngressError::invalid_request(
            "invalid HTTP content-length",
        ));
    }
    value
        .parse()
        .map_err(|_| EntryHttpIngressError::invalid_request("invalid HTTP content-length"))
}

fn valid_authority_port(port: &str) -> bool {
    !port.is_empty()
        && !port.starts_with('0')
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0)
}

fn is_http_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        ..=b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
                )
        })
}

/// URL path-segment percent-decode: decodes `%XX` bytes without turning literal `+` into spaces.
pub fn percent_decode_path_segment(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;
    while i < len {
        if bytes[i] == b'%' && i + 2 < len {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// URL query percent-decode: decodes `%XX` bytes and `+` into spaces, keeping literal bytes otherwise.
pub fn percent_decode_query(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;
    while i < len {
        if bytes[i] == b'%' && i + 2 < len {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn loopback_origin_policy_rejects_null_file_and_remote_origins() {
        assert!(validate_loopback_origin(None, "localhost:8787"));
        assert!(validate_loopback_origin(
            Some("http://localhost:8787"),
            "localhost:8787"
        ));
        assert!(validate_loopback_origin(
            Some("HTTPS://127.0.0.1:443"),
            "LOCALHOST"
        ));
        assert!(validate_loopback_origin(
            Some("http://[::1]:8788"),
            "[::1]:8787"
        ));

        for (origin, host) in [
            ("null", "localhost"),
            ("NULL", "127.0.0.1"),
            ("file://", "localhost"),
            ("file:///tmp/test.html", "localhost"),
            ("https://evil.example", "localhost"),
            ("http://localhost.evil:8787", "localhost:8787"),
            ("http://user@localhost:8787", "localhost:8787"),
            ("http://localhost:8787/path", "localhost:8787"),
            ("http://localhost:0", "localhost:8787"),
            ("http://127.0.0.1:08787", "127.0.0.1:8787"),
            ("http:// localhost:8787", "localhost:8787"),
            ("http://localhost:8787\n", "localhost:8787"),
            ("http://::1:8787", "localhost:8787"),
            ("http://[localhost]:8787", "localhost:8787"),
            ("http://[127.0.0.1]:8787", "127.0.0.1:8787"),
            ("http://localhost:8787", "example.test:8787"),
        ] {
            assert!(
                !validate_loopback_origin(Some(origin), host),
                "origin={origin} host={host} must be rejected"
            );
        }
    }

    #[test]
    fn read_http_request_head_reads_generic_stream_and_enforces_host() {
        let mut ok = Cursor::new(b"GET /memory/ws HTTP/1.1\r\nHost: localhost:8787\r\n\r\n");
        let head = read_http_request_head(
            &mut ok,
            EntryHttpIngressLimits::new(1024, 0).expect("limits"),
        )
        .expect("head");
        assert_eq!(head.method(), "GET");
        assert_eq!(head.target(), "/memory/ws");
        assert_eq!(head.header("host"), Some("localhost:8787"));

        let mut no_host = Cursor::new(b"GET /memory/ws HTTP/1.1\r\n\r\n");
        let err = read_http_request_head(
            &mut no_host,
            EntryHttpIngressLimits::new(1024, 0).expect("limits"),
        )
        .expect_err("missing Host must fail");
        assert_eq!(err.kind(), EntryHttpIngressErrorKind::InvalidRequest);
    }

    #[test]
    fn find_header_end_in_chunk_handles_split_terminators_and_exact_budget() {
        let mut acc = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r".to_vec();
        assert_eq!(
            find_header_end_in_chunk(&acc, b"\nBODY", 64).expect("split"),
            Some(1)
        );

        let head = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
        assert_eq!(
            find_header_end_in_chunk(
                &[],
                &format!("{}TAIL", std::str::from_utf8(head).unwrap()).into_bytes(),
                head.len()
            )
            .expect("exact max budget"),
            Some(head.len())
        );

        acc.clear();
        let err = find_header_end_in_chunk(&acc, &head[..head.len() - 1], head.len() - 1)
            .expect_err("over budget without terminator must reject");
        assert_eq!(err.kind(), EntryHttpIngressErrorKind::PayloadTooLarge);
    }

    #[test]
    fn read_accepted_tcp_http_request_head_leaves_body_bytes_untouched() {
        use std::io::Write;
        use std::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let payload =
            b"POST /memory/recall HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\nping";
        let mut client = TcpStream::connect(addr).expect("connect");
        let mut accepted = EntryAcceptedTcpStream::accept(&listener).expect("accept");
        client.write_all(payload).expect("write payload");

        let head = read_accepted_tcp_http_request_head(
            &mut accepted,
            EntryHttpIngressLimits::new(payload.len() - 4, 16).expect("exact header budget"),
        )
        .expect("head");
        assert_eq!(head.method(), "POST");
        assert_eq!(head.content_length(), 4);

        let mut body = [0_u8; 4];
        accepted
            .read_exact(&mut body)
            .expect("body must stay intact");
        assert_eq!(&body, b"ping");
    }

    #[test]
    fn read_accepted_tcp_http_request_head_rejects_oversized_headers() {
        use std::io::Write;
        use std::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let mut client = TcpStream::connect(addr).expect("connect");
        let mut accepted = EntryAcceptedTcpStream::accept(&listener).expect("accept");
        client
            .write_all(b"GET /memory/ws HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .expect("write payload");

        let err = read_accepted_tcp_http_request_head(
            &mut accepted,
            EntryHttpIngressLimits::new(16, 0).expect("limits"),
        )
        .expect_err("oversized header must fail");
        assert_eq!(err.kind(), EntryHttpIngressErrorKind::PayloadTooLarge);
    }

    #[test]
    fn percent_decode_path_segment_decodes_hex_and_preserves_plus() {
        assert_eq!(
            percent_decode_path_segment("esp32%3Aliving%40home+1%2Fnode"),
            "esp32:living@home+1/node"
        );
        assert_eq!(
            percent_decode_path_segment("%E5%AE%A2%E5%8E%85%E8%AE%BE%E5%A4%87"),
            "客厅设备"
        );
    }
}
