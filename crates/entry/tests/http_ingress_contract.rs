use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use bm_entry::{
    ensure_loopback_host, is_json_content_type, is_loopback_origin, read_authorized_http_request,
    read_http_request_head, EntryAcceptedTcpStream, EntryAuthConfig, EntryBearerPrincipal,
    EntryHttpAuthorization, EntryHttpIngressErrorKind, EntryHttpIngressLimits,
    EntryOperationCapability,
};

fn auth_config(
    capabilities: impl IntoIterator<Item = EntryOperationCapability>,
) -> EntryAuthConfig {
    EntryAuthConfig::required_bearer_principal(
        "ingress-token",
        EntryBearerPrincipal::new("ingress-principal", "owner-default", capabilities),
    )
}

fn accepted_head_then_stall(head: String) -> (EntryAcceptedTcpStream, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ingress listener");
    let addr = listener.local_addr().expect("ingress listener address");
    let client = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).expect("connect ingress listener");
        stream
            .write_all(head.as_bytes())
            .expect("write request head");
        std::thread::sleep(Duration::from_millis(500));
    });
    let accepted = EntryAcceptedTcpStream::accept(&listener).expect("accept ingress stream");
    (accepted, client)
}

#[test]
fn unauthenticated_request_is_rejected_before_body_read() {
    let auth = auth_config([EntryOperationCapability::Recall]);
    let head = "POST /v1/recall HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer wrong\r\ncontent-length: 1024\r\n\r\n".to_string();
    let (mut stream, client) = accepted_head_then_stall(head);
    let started = Instant::now();
    let error = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 2048).expect("limits"),
        |accepted, head| {
            EntryHttpAuthorization::require(
                auth.authenticate_accepted_tcp_stream(
                    accepted,
                    head.header("authorization"),
                    "loopback",
                ),
                EntryOperationCapability::Recall,
            )
        },
    )
    .expect_err("wrong bearer must fail before body");
    assert_eq!(error.kind(), EntryHttpIngressErrorKind::Unauthorized);
    assert!(started.elapsed() < Duration::from_millis(250));
    client.join().expect("client");
}

#[test]
fn missing_capability_is_rejected_before_body_read() {
    let auth = auth_config([EntryOperationCapability::Project]);
    let head = "POST /v1/recall HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer ingress-token\r\ncontent-length: 1024\r\n\r\n".to_string();
    let (mut stream, client) = accepted_head_then_stall(head);
    let started = Instant::now();
    let error = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 2048).expect("limits"),
        |accepted, head| {
            EntryHttpAuthorization::require(
                auth.authenticate_accepted_tcp_stream(
                    accepted,
                    head.header("authorization"),
                    "loopback",
                ),
                EntryOperationCapability::Recall,
            )
        },
    )
    .expect_err("missing capability must fail before body");
    assert_eq!(error.kind(), EntryHttpIngressErrorKind::Forbidden);
    assert!(started.elapsed() < Duration::from_millis(250));
    client.join().expect("client");
}

#[test]
fn authorized_request_reads_exact_declared_body() {
    let auth = auth_config([EntryOperationCapability::Recall]);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ingress listener");
    let addr = listener.local_addr().expect("ingress listener address");
    let client = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).expect("connect ingress listener");
        stream
            .write_all(
                b"POST /v1/recall HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer ingress-token\r\ncontent-length: 2\r\n\r\n{}",
            )
            .expect("write request");
        stream.shutdown(Shutdown::Write).expect("shutdown request");
    });
    let mut stream = EntryAcceptedTcpStream::accept(&listener).expect("accept ingress stream");
    let request = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 2048).expect("limits"),
        |accepted, head| {
            EntryHttpAuthorization::require(
                auth.authenticate_accepted_tcp_stream(
                    accepted,
                    head.header("authorization"),
                    "loopback",
                ),
                EntryOperationCapability::Recall,
            )
        },
    )
    .expect("authorized request");
    let (head, body, decision) = request.into_parts();
    assert_eq!(head.method(), "POST");
    assert_eq!(head.target(), "/v1/recall");
    assert_eq!(body, b"{}");
    assert!(decision.is_authenticated());
    client.join().expect("client");
}

#[test]
fn shared_origin_host_and_json_content_type_golden_vectors() {
    for valid in [
        "http://127.0.0.1:8787",
        "HTTPS://LOCALHOST:443",
        "http://[::1]:8788",
        "http://localhost",
    ] {
        assert!(is_loopback_origin(valid), "must accept {valid}");
    }
    for invalid in [
        "",
        "null",
        " http://127.0.0.1:8787",
        "http://127.0.0.1:8787 ",
        "http://127.0.0.1:08787",
        "http://127.0.0.1:0",
        "http://127.0.0.1:8787\n",
        "http://127.0.0.1:8787/path",
        "http://evil.example:8787",
        "file:///etc/passwd",
    ] {
        assert!(!is_loopback_origin(invalid), "must reject {invalid:?}");
    }

    let ok_head = read_http_request_head(
        &mut std::io::Cursor::new(b"GET /v1/models HTTP/1.1\r\nHost: [::1]:8787\r\n\r\n"),
        EntryHttpIngressLimits::new(1024, 0).expect("limits"),
    )
    .expect("head");
    assert!(ensure_loopback_host(&ok_head).is_ok());

    let rebinding_head = read_http_request_head(
        &mut std::io::Cursor::new(b"GET /v1/models HTTP/1.1\r\nHost: evil.example:8787\r\n\r\n"),
        EntryHttpIngressLimits::new(1024, 0).expect("limits"),
    )
    .expect("head");
    let err = ensure_loopback_host(&rebinding_head).expect_err("must reject non-loopback host");
    assert_eq!(err.kind(), EntryHttpIngressErrorKind::Forbidden);

    for valid_ct in [
        "application/json",
        "Application/JSON; charset=utf-8",
        " application/json ; Charset=UTF-8 ",
    ] {
        assert!(is_json_content_type(valid_ct), "must accept {valid_ct}");
    }
    for invalid_ct in [
        "",
        "text/plain",
        "application/json-patch+json",
        "application/json\r\nX-Inject: 1",
    ] {
        assert!(
            !is_json_content_type(invalid_ct),
            "must reject {invalid_ct:?}"
        );
    }
}

#[test]
fn two_phase_deadlines_allow_slow_body_kill_slowloris_and_cap_by_request_deadline() {
    let auth = auth_config([EntryOperationCapability::Recall]);

    // 1. Slow body (> header_read_timeout, < read_deadline) succeeds.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let client = std::thread::spawn(move || {
        let mut s = TcpStream::connect(addr).expect("connect");
        s.write_all(
            b"POST /v1/recall HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer ingress-token\r\ncontent-length: 2\r\n\r\n",
        )
        .expect("head");
        std::thread::sleep(Duration::from_millis(160));
        s.write_all(b"{}").expect("body");
    });
    let mut stream = EntryAcceptedTcpStream::accept(&listener).expect("accept");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    stream.set_read_deadline(Some(Instant::now() + Duration::from_secs(2)));
    stream.set_header_read_timeout(Some(Duration::from_millis(80)));
    let req = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 1024).expect("limits"),
        |accepted, head| {
            EntryHttpAuthorization::require(
                auth.authenticate_accepted_tcp_stream(
                    accepted,
                    head.header("authorization"),
                    "loopback",
                ),
                EntryOperationCapability::Recall,
            )
        },
    )
    .expect("slow body within read_deadline must succeed");
    assert_eq!(req.into_parts().1, b"{}");
    assert_eq!(
        stream.read_timeout().expect("restored"),
        Some(Duration::from_secs(2))
    );
    client.join().expect("client");

    // 2. Slowloris trickling 1 byte every 50ms must be cut off at single-anchored header_read_timeout.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let client = std::thread::spawn(move || {
        let mut s = TcpStream::connect(addr).expect("connect");
        for b in b"GET /v1/models HTTP/1.1\r\nhost: localhost\r\n\r\n" {
            if s.write_all(&[*b]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(45));
        }
    });
    let mut stream = EntryAcceptedTcpStream::accept(&listener).expect("accept");
    stream.set_read_deadline(Some(Instant::now() + Duration::from_secs(5)));
    stream.set_header_read_timeout(Some(Duration::from_millis(120)));
    let started = Instant::now();
    let err = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 1024).expect("limits"),
        |accepted, head| {
            EntryHttpAuthorization::require(
                auth.authenticate_accepted_tcp_stream(
                    accepted,
                    head.header("authorization"),
                    "loopback",
                ),
                EntryOperationCapability::Recall,
            )
        },
    )
    .expect_err("slowloris header must time out");
    assert_eq!(err.kind(), EntryHttpIngressErrorKind::Io);
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "header timeout must not reset per byte: {:?}",
        started.elapsed()
    );
    drop(stream);
    client.join().expect("client");

    // 3. header_read_timeout > read_deadline still caps at read_deadline, and zero/expired fails TimedOut cleanly.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let _client = std::thread::spawn(move || {
        let _s = TcpStream::connect(addr).expect("connect");
        std::thread::sleep(Duration::from_millis(400));
    });
    let mut stream = EntryAcceptedTcpStream::accept(&listener).expect("accept");
    stream.set_read_deadline(Some(Instant::now() + Duration::from_millis(100)));
    stream.set_header_read_timeout(Some(Duration::from_secs(10)));
    let started = Instant::now();
    let err = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 1024).expect("limits"),
        |_, _| unreachable!(),
    )
    .expect_err("header_read_timeout must never relax read_deadline");
    assert_eq!(err.kind(), EntryHttpIngressErrorKind::Io);
    assert!(started.elapsed() < Duration::from_millis(400));

    // Zero header_read_timeout fails with TimedOut (not InvalidInput).
    stream.set_read_deadline(Some(Instant::now() + Duration::from_secs(1)));
    stream.set_header_read_timeout(Some(Duration::ZERO));
    let zero_err = read_authorized_http_request(
        &mut stream,
        EntryHttpIngressLimits::new(4096, 1024).expect("limits"),
        |_, _| unreachable!(),
    )
    .expect_err("zero header timeout must return TimedOut");
    assert_eq!(zero_err.kind(), EntryHttpIngressErrorKind::Io);
    assert!(
        zero_err.message().contains("deadline expired"),
        "{zero_err}"
    );
}

#[test]
fn http_head_rejects_bare_cr_lf_control_bytes_and_invalid_targets() {
    let limits = EntryHttpIngressLimits::new(4096, 1024).expect("limits");
    let invalid_heads: &[&[u8]] = &[
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nX-Benign: foo\nTransfer-Encoding: chunked\r\n\r\n",
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nX-Bare-Cr: foo\rbar\r\n\r\n",
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nX-Vt: \x0bvalue\r\n\r\n",
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nX-Ff: value\x0c\r\n\r\n",
        b"GET /v1/models\nInjected HTTP/1.1\r\nHost: localhost\r\n\r\n",
        b"GET /v1/models\x7f HTTP/1.1\r\nHost: localhost\r\n\r\n",
    ];
    for raw in invalid_heads {
        let mut cursor = std::io::Cursor::new(*raw);
        let err = read_http_request_head(&mut cursor, limits)
            .expect_err("malformed header or target must be rejected");
        assert_eq!(err.kind(), EntryHttpIngressErrorKind::InvalidRequest);
    }

    let mut valid_ows =
        std::io::Cursor::new(b"GET /v1/models HTTP/1.1\r\nHost: \t localhost:8787 \t\r\n\r\n");
    let head = read_http_request_head(&mut valid_ows, limits).expect("OWS spaces/tabs allowed");
    assert_eq!(head.header("host"), Some("localhost:8787"));
}

#[test]
fn discard_currently_buffered_input_is_bounded_for_streaming_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_writer = std::sync::Arc::clone(&stop);
    let client = std::thread::spawn(move || {
        let mut s = TcpStream::connect(addr).expect("connect");
        let chunk = [b'A'; 16 * 1024];
        for _ in 0..32 {
            if stop_writer.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if s.write_all(&chunk).is_err() {
                break;
            }
        }
    });
    let mut accepted = EntryAcceptedTcpStream::accept(&listener).expect("accept");
    std::thread::sleep(Duration::from_millis(20));
    let started = Instant::now();
    accepted
        .discard_currently_buffered_input()
        .expect("bounded discard must return promptly");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "discard took too long: {:?}",
        started.elapsed()
    );
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    drop(accepted);
    client.join().expect("client");
}
