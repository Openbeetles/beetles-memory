use crate::console::{http_base_url, join_url, EntryConsoleLlmGatewaySmokeCheck};
use crate::endpoint_url::ParsedEndpointUrl;

pub(crate) const LOCAL_GATEWAY_CHECK_ID: &str = "provider-capabilities";
pub(crate) const DEFAULT_LOCAL_GATEWAY_ENDPOINT: &str = "127.0.0.1:8787";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalGatewayProbeTarget {
    pub(crate) url: String,
    pub(crate) is_loopback: bool,
}

pub(crate) fn resolve_local_gateway_probe_target(endpoint: &str) -> LocalGatewayProbeTarget {
    let base_url = http_base_url(endpoint, DEFAULT_LOCAL_GATEWAY_ENDPOINT);
    let url = join_url(&base_url, "v1/bm/provider-capabilities");
    let is_loopback = ParsedEndpointUrl::parse_with_stage(&url, "console_gateway_probe")
        .is_ok_and(|parsed| parsed.is_loopback());
    LocalGatewayProbeTarget { url, is_loopback }
}

pub(crate) fn local_provider_capabilities_check_for(
    endpoint: &str,
) -> EntryConsoleLlmGatewaySmokeCheck {
    let target = resolve_local_gateway_probe_target(endpoint);
    EntryConsoleLlmGatewaySmokeCheck {
        id: LOCAL_GATEWAY_CHECK_ID.to_string(),
        label: "Local Gateway provider capabilities".to_string(),
        status: if target.is_loopback && cfg!(feature = "governance-model-client-reqwest") {
            "draft"
        } else {
            "blocked"
        }
        .to_string(),
        endpoint: target.url,
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
pub(crate) fn probe_provider_capabilities(endpoint: &str) -> (&'static str, Option<u16>) {
    use std::io::Read as _;

    const TIMEOUT_MS: u64 = 3_000;
    const RESPONSE_LIMIT: u64 = 24 * 1024;

    if !ParsedEndpointUrl::parse_with_stage(endpoint, "console_gateway_probe")
        .is_ok_and(|parsed| parsed.is_loopback())
    {
        return ("non_loopback_endpoint", None);
    }

    let Ok(builder) = crate::governance_model_client::direct_http_client_builder(TIMEOUT_MS) else {
        return ("runner_unavailable", None);
    };
    let Ok(client) = builder.build() else {
        return ("runner_unavailable", None);
    };
    let response = match client.get(endpoint).send() {
        Ok(response) => response,
        Err(error) if error.is_timeout() => return ("timed_out", None),
        Err(_) => return ("request_failed", None),
    };
    let status = response.status();
    let http_status = Some(status.as_u16());
    if matches!(status.as_u16(), 401 | 403) {
        return ("auth_required", http_status);
    }
    if !status.is_success() {
        return ("unexpected_http_status", http_status);
    }
    if response
        .content_length()
        .is_some_and(|length| length > RESPONSE_LIMIT)
    {
        return ("response_budget_exceeded", http_status);
    }
    let mut body = Vec::new();
    if response
        .take(RESPONSE_LIMIT + 1)
        .read_to_end(&mut body)
        .is_err()
    {
        return ("response_read_failed", http_status);
    }
    if body.len() as u64 > RESPONSE_LIMIT {
        return ("response_budget_exceeded", http_status);
    }

    let valid = serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|report| {
        report
            .get("provider_name")
            .is_some_and(serde_json::Value::is_string)
            && report
                .get("models")
                .is_some_and(serde_json::Value::is_array)
    });
    if valid {
        ("available", http_status)
    } else {
        ("invalid_response", http_status)
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_local_gateway_probe_target;

    #[test]
    fn resolve_local_gateway_probe_target_enforces_loopback_only() {
        let custom_port = resolve_local_gateway_probe_target("127.0.0.1:18787");
        assert!(custom_port.is_loopback);
        assert_eq!(
            custom_port.url,
            "http://127.0.0.1:18787/v1/bm/provider-capabilities"
        );

        let localhost = resolve_local_gateway_probe_target("localhost:9100");
        assert!(localhost.is_loopback);
        assert_eq!(
            localhost.url,
            "http://localhost:9100/v1/bm/provider-capabilities"
        );

        let ipv6_loopback = resolve_local_gateway_probe_target("http://[::1]:9000/");
        assert!(ipv6_loopback.is_loopback);
        assert_eq!(
            ipv6_loopback.url,
            "http://[::1]:9000/v1/bm/provider-capabilities"
        );

        let remote = resolve_local_gateway_probe_target("https://gateway.example.test");
        assert!(!remote.is_loopback);
        assert_eq!(
            remote.url,
            "https://gateway.example.test/v1/bm/provider-capabilities"
        );

        let link_local = resolve_local_gateway_probe_target("http://169.254.169.254");
        assert!(!link_local.is_loopback);
    }
}

#[cfg(all(test, feature = "governance-model-client-std"))]
mod gateway_probe_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::probe_provider_capabilities;

    #[test]
    fn local_probe_blocks_non_loopback_target_before_network() {
        assert_eq!(
            probe_provider_capabilities("https://gateway.example.test/v1/bm/provider-capabilities"),
            ("non_loopback_endpoint", None)
        );
    }

    #[test]
    fn local_probe_reports_only_bounded_gateway_capability_status() {
        for (body, expected) in [
            (
                r#"{"provider_name":"fixture","models":[]}"#.to_string(),
                "available",
            ),
            ("{}".to_string(), "invalid_response"),
            (" ".repeat(24 * 1024 + 1), "response_budget_exceeded"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("fixture listener");
            let endpoint = format!(
                "http://{}/v1/bm/provider-capabilities",
                listener.local_addr().expect("fixture address")
            );
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("probe request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("fixture read timeout");
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                request.read_line(&mut line).expect("request line");
                assert_eq!(line, "GET /v1/bm/provider-capabilities HTTP/1.1\r\n");
                loop {
                    line.clear();
                    if request.read_line(&mut line).expect("request header") == 0 || line == "\r\n"
                    {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .expect("response header");
                if body.len() <= 24 * 1024 {
                    stream.write_all(body.as_bytes()).expect("response body");
                }
            });
            assert_eq!(
                probe_provider_capabilities(&endpoint),
                (expected, Some(200))
            );
            server.join().expect("probe fixture finished");
        }
    }
}
