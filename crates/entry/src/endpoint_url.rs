use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Clone, Debug, PartialEq, Eq)]
enum EndpointHostKind {
    Ipv4(Ipv4Addr),
    Ipv6(Ipv6Addr),
    Domain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedEndpointUrl {
    canonical: String,
    scheme: &'static str,
    host: String,
    host_kind: EndpointHostKind,
    port: u16,
    path: String,
}

impl ParsedEndpointUrl {
    pub(crate) fn parse(raw: &str) -> bm_sdk::Result<Self> {
        Self::parse_with_stage(raw, "governance_model_http")
    }

    pub(crate) fn parse_with_stage(raw: &str, stage: &'static str) -> bm_sdk::Result<Self> {
        if raw.is_empty()
            || !raw.is_ascii()
            || raw
                .chars()
                .any(|ch| ch.is_ascii_whitespace() || ch.is_control() || ch == '\\')
        {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "endpoint must be non-empty ASCII without whitespace, control characters, or backslashes",
            ));
        }

        let (scheme, default_port, rest) = parse_scheme(raw, stage)?;
        if let Some((before_query, _)) = rest.split_once(['?', '#']) {
            if before_query.len() < rest.len() {
                return Err(bm_sdk::Error::invalid_input(
                    stage,
                    "endpoint must not contain query or fragment",
                ));
            }
        }

        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "endpoint must contain a valid host without userinfo",
            ));
        }

        let (host, host_kind, explicit_port) = parse_authority(authority, stage)?;
        validate_path(path, stage)?;
        let port = explicit_port.unwrap_or(default_port);
        let canonical = if port == default_port {
            format!("{scheme}://{host}{path}")
        } else {
            format!("{scheme}://{host}:{port}{path}")
        };
        Ok(Self {
            canonical,
            scheme,
            host,
            host_kind,
            port,
            path: path.to_string(),
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.canonical
    }

    pub(crate) fn scheme(&self) -> &str {
        self.scheme
    }

    #[cfg(test)]
    pub(crate) fn host_str(&self) -> &str {
        &self.host
    }

    #[cfg(test)]
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn is_loopback(&self) -> bool {
        match self.host_kind {
            EndpointHostKind::Ipv4(addr) => addr.is_loopback(),
            EndpointHostKind::Ipv6(addr) => addr.is_loopback(),
            EndpointHostKind::Domain => self.host.eq_ignore_ascii_case("localhost"),
        }
    }

    pub(crate) fn exact_origin(&self) -> bm_sdk::Result<(String, String, u16)> {
        self.exact_origin_with_stage("governance_model_http")
    }

    pub(crate) fn exact_origin_with_stage(
        &self,
        stage: &'static str,
    ) -> bm_sdk::Result<(String, String, u16)> {
        if self.scheme != "https" && !(self.scheme == "http" && self.is_loopback()) {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "non-loopback governance endpoint must use HTTPS",
            ));
        }
        Ok((self.scheme.to_string(), self.host.clone(), self.port))
    }
}

fn parse_scheme<'a>(
    raw: &'a str,
    stage: &'static str,
) -> bm_sdk::Result<(&'static str, u16, &'a str)> {
    let Some((scheme_raw, rest)) = raw.split_once("://") else {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint must be an absolute http or https URL",
        ));
    };
    if scheme_raw.eq_ignore_ascii_case("https") {
        Ok(("https", 443, rest))
    } else if scheme_raw.eq_ignore_ascii_case("http") {
        Ok(("http", 80, rest))
    } else {
        Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint must use http or https",
        ))
    }
}

fn parse_authority(
    authority: &str,
    stage: &'static str,
) -> bm_sdk::Result<(String, EndpointHostKind, Option<u16>)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_raw, tail)) = after_open.split_once(']') else {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "unclosed IPv6 literal in endpoint host",
            ));
        };
        if ipv6_raw.is_empty() || ipv6_raw.contains('%') {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "invalid IPv6 literal in endpoint host",
            ));
        }
        let ipv6 = ipv6_raw
            .parse::<Ipv6Addr>()
            .map_err(|_| bm_sdk::Error::invalid_input(stage, "invalid IPv6 address in endpoint"))?;
        let port = if tail.is_empty() {
            None
        } else if let Some(port_raw) = tail.strip_prefix(':') {
            Some(parse_port(port_raw, stage)?)
        } else {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "unexpected characters after IPv6 literal",
            ));
        };
        return Ok((format!("[{ipv6}]"), EndpointHostKind::Ipv6(ipv6), port));
    }

    if authority.contains('[') || authority.contains(']') {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "malformed bracket in endpoint host",
        ));
    }

    let (host_raw, port) = match authority.split_once(':') {
        Some((host_part, port_part)) => {
            if port_part.contains(':') {
                return Err(bm_sdk::Error::invalid_input(
                    stage,
                    "unbracketed IPv6 literal or duplicate port separator",
                ));
            }
            (host_part, Some(parse_port(port_part, stage)?))
        }
        None => (authority, None),
    };

    if host_raw.is_empty() {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint host is missing",
        ));
    }

    if let Ok(ipv4) = host_raw.parse::<Ipv4Addr>() {
        return Ok((ipv4.to_string(), EndpointHostKind::Ipv4(ipv4), port));
    }

    validate_domain_name(host_raw, stage)?;
    Ok((
        host_raw.to_ascii_lowercase(),
        EndpointHostKind::Domain,
        port,
    ))
}

fn parse_port(raw: &str, stage: &'static str) -> bm_sdk::Result<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint port must be a valid decimal port number",
        ));
    }
    let port = raw
        .parse::<u16>()
        .map_err(|_| bm_sdk::Error::invalid_input(stage, "endpoint port out of range"))?;
    if port == 0 {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint port must be greater than zero",
        ));
    }
    Ok(port)
}

fn validate_domain_name(host: &str, stage: &'static str) -> bm_sdk::Result<()> {
    if host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "invalid endpoint domain name",
        ));
    }
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "invalid endpoint domain label",
            ));
        }
        last_label = label;
    }
    let is_hex_number_label = last_label.len() >= 2
        && last_label[..2].eq_ignore_ascii_case("0x")
        && last_label[2..].bytes().all(|byte| byte.is_ascii_hexdigit());
    if is_hex_number_label || !last_label.bytes().any(|byte| byte.is_ascii_alphabetic()) {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint numeric IPv4 or domain name is invalid",
        ));
    }
    Ok(())
}

fn validate_path(path: &str, stage: &'static str) -> bm_sdk::Result<()> {
    let bytes = path.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte == b'%' {
            if idx + 2 >= bytes.len()
                || !bytes[idx + 1].is_ascii_hexdigit()
                || !bytes[idx + 2].is_ascii_hexdigit()
            {
                return Err(bm_sdk::Error::invalid_input(
                    stage,
                    "endpoint path contains malformed percent-encoding",
                ));
            }
            idx += 3;
            continue;
        }
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'/' | b'-'
                    | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            );
        if !allowed {
            return Err(bm_sdk::Error::invalid_input(
                stage,
                "endpoint path contains disallowed characters",
            ));
        }
        idx += 1;
    }
    if path.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(bm_sdk::Error::invalid_input(
            stage,
            "endpoint path must not contain dot segments",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ParsedEndpointUrl;

    #[test]
    fn parses_standard_https_http_loopback_and_ipv6_urls() {
        let openai = ParsedEndpointUrl::parse("HTTPS://Api.OpenAI.COM/v1/responses").unwrap();
        assert_eq!(openai.scheme(), "https");
        assert_eq!(openai.as_str(), "https://api.openai.com/v1/responses");
        assert_eq!(openai.host_str(), "api.openai.com");
        assert_eq!(openai.port(), 443);
        assert_eq!(openai.path(), "/v1/responses");
        assert!(!openai.is_loopback());
        assert_eq!(
            openai.exact_origin().unwrap(),
            ("https".to_string(), "api.openai.com".to_string(), 443)
        );

        let local = ParsedEndpointUrl::parse("http://127.0.0.1:11434/api").unwrap();
        assert!(local.is_loopback());
        assert_eq!(
            local.exact_origin().unwrap(),
            ("http".to_string(), "127.0.0.1".to_string(), 11434)
        );

        let localhost = ParsedEndpointUrl::parse("http://LocalHost/v1").unwrap();
        assert!(localhost.is_loopback());
        assert_eq!(localhost.port(), 80);
        assert_eq!(
            localhost.exact_origin().unwrap(),
            ("http".to_string(), "localhost".to_string(), 80)
        );

        let ipv6 = ParsedEndpointUrl::parse("http://[0:0:0:0:0:0:0:1]:11434/api/chat").unwrap();
        assert!(ipv6.is_loopback());
        assert_eq!(ipv6.host_str(), "[::1]");
        assert_eq!(
            ipv6.exact_origin().unwrap(),
            ("http".to_string(), "[::1]".to_string(), 11434)
        );

        let root_only = ParsedEndpointUrl::parse("https://responses.example.com").unwrap();
        assert_eq!(root_only.path(), "/");
    }

    #[test]
    fn rejects_disallowed_schemes_userinfo_query_fragment_whitespace_and_bad_hosts() {
        for bad in [
            "",
            "ftp://example.com/v1",
            "https://user:pass@api.example.com/v1",
            "https://user@api.example.com/v1",
            "https://api.example.com/v1?key=1",
            "https://api.example.com/v1#frag",
            "https://api.example.com/v1 with space",
            "https://api.example.com\\v1",
            "https:///v1",
            "https://:443/v1",
            "https://api.example.com:0/v1",
            "https://api.example.com:70000/v1",
            "https://api.example.com:/v1",
            "http://[::1/v1",
            "http://[::1%lo0]/v1",
            "http://::1:11434/v1",
            "https://999.999.999.999/v1",
            "https://-bad.example.com/v1",
            "https://bad-.example.com/v1",
            "https://0x7f000001/v1",
            "https://127.0.0.0x1/v1",
            "https://0177.0.0.0x1/v1",
            "https://0x7f.0x1/v1",
            "https://0xa9fea9fe/v1",
            "https://api.example.com/v1/../v2",
            "https://api.example.com/v1/./responses",
            "https://api.example.com/v1/%zz",
            "https://api.example.com/v1/<bad>",
            "https://api.example.com/v1\u{00a0}",
        ] {
            assert!(
                ParsedEndpointUrl::parse(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }

        assert_eq!(
            ParsedEndpointUrl::parse("https://api.example.com/v1/foo%20bar")
                .unwrap()
                .path(),
            "/v1/foo%20bar"
        );

        let err = ParsedEndpointUrl::parse("http://example.com/v1")
            .unwrap()
            .exact_origin()
            .expect_err("non-loopback http must fail");
        assert_eq!(err.stage(), "governance_model_http");
    }
}
