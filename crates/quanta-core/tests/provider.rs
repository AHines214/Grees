use quanta_core::provider::{
    decode_response, encode_request, HttpModel, HttpTransport, LoopbackHttpTransport,
    ProviderConfig, ProviderError, MAX_BODY_BYTES, MAX_HISTORY_EVENTS, MAX_TEXT_BYTES,
    MAX_TIMEOUT_MS, PROVIDER_PROTOCOL_VERSION,
};
use quanta_core::tools::{ToolCall, ToolError, ToolRecord, ToolRegistry, Value};
use quanta_core::{execute_with_tools, Decision, Event, EventKind, Model};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn base_config(url: &str) -> ProviderConfig {
    ProviderConfig {
        endpoint_url: url.into(),
        model_name: "mock-model-v1:latest".into(),
        timeout_ms: 5_000,
        max_request_bytes: MAX_BODY_BYTES,
        max_response_bytes: MAX_BODY_BYTES,
        max_history_events: MAX_HISTORY_EVENTS,
        api_key_env: None,
    }
}

#[test]
fn config_validation_rejects_bad_urls_models_bounds_and_env_names() {
    assert!(base_config("http://127.0.0.1:8080/v1/decide").validate().is_ok());
    assert!(base_config("https://api.example.com/v1/decide").validate().is_ok());

    for bad_scheme in ["ftp://example.com/a", "file:///etc/passwd", "ws://127.0.0.1:1"] {
        assert_eq!(
            base_config(bad_scheme).validate(),
            Err(ProviderError::UnsupportedScheme),
            "url: {bad_scheme}"
        );
    }

    for bad_url in [
        "http://user:pass@127.0.0.1:8080/decide",
        "https://token@api.example.com/decide",
        "http://127.0.0.1:8080/bad path",
        "http://127.0.0.1:8080/\nHeader: x",
        "http:///nohost",
        "http://:8080/nohost",
    ] {
        assert!(
            matches!(base_config(bad_url).validate(), Err(ProviderError::InvalidConfig(_))),
            "url: {bad_url}"
        );
    }

    let mut cfg = base_config("http://127.0.0.1:8080/decide");
    for bad_model in ["", "bad model", "bad$model"] {
        cfg.model_name = bad_model.into();
        assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    }
    cfg.model_name = "a".repeat(129);
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.model_name = "ok-model_1.0:v2/sub".into();

    cfg.timeout_ms = 0;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.timeout_ms = MAX_TIMEOUT_MS + 1;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.timeout_ms = 1_000;

    cfg.max_request_bytes = 0;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.max_request_bytes = MAX_BODY_BYTES + 1;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.max_request_bytes = 1024;

    cfg.max_response_bytes = 0;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.max_response_bytes = MAX_BODY_BYTES + 1;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.max_response_bytes = 1024;

    cfg.max_history_events = MAX_HISTORY_EVENTS + 1;
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.max_history_events = 0;
    assert!(cfg.validate().is_ok());

    for bad_env in ["", "lowercase", "1STARTS_WITH_DIGIT", "BAD-DASH", "BAD=SECRET"] {
        cfg.api_key_env = Some(bad_env.into());
        assert!(
            matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))),
            "env: {bad_env}"
        );
    }
    cfg.api_key_env = Some("a".repeat(65).to_uppercase());
    assert!(matches!(cfg.validate(), Err(ProviderError::InvalidConfig(_))));
    cfg.api_key_env = Some("QUANTA_PROVIDER_KEY_1".into());
    assert!(cfg.validate().is_ok());
}

#[test]
fn encode_request_encodes_all_event_kinds_and_enforces_limits() {
    let mut args = BTreeMap::new();
    args.insert("a".into(), Value::Integer(2));
    args.insert("b".into(), Value::Integer(3));
    let call = ToolCall {
        name: "add".into(),
        arguments: args,
    };
    let history = vec![
        Event {
            kind: EventKind::Started,
            step: 0,
            value: "task".into(),
            tool: None,
        },
        Event {
            kind: EventKind::Continued,
            step: 1,
            value: "plan".into(),
            tool: None,
        },
        Event {
            kind: EventKind::ToolResult,
            step: 2,
            value: String::new(),
            tool: Some(ToolRecord {
                call: call.clone(),
                outcome: Ok(Value::Integer(5)),
            }),
        },
        Event {
            kind: EventKind::ToolResult,
            step: 3,
            value: String::new(),
            tool: Some(ToolRecord {
                call,
                outcome: Err(ToolError::Overflow),
            }),
        },
    ];

    let cfg = base_config("http://127.0.0.1:8080/decide");
    let raw = encode_request(&cfg, "task", &history).expect("encode succeeds");
    let parsed: serde_json::Value = serde_json::from_slice(&raw).expect("valid json");
    assert_eq!(parsed["version"], PROVIDER_PROTOCOL_VERSION);
    assert_eq!(parsed["model"], "mock-model-v1:latest");
    assert_eq!(parsed["input"], "task");
    assert_eq!(parsed["history"][0], serde_json::json!({"kind":"Started","step":0,"value":"task"}));
    assert_eq!(parsed["history"][1], serde_json::json!({"kind":"Continued","step":1,"value":"plan"}));
    assert_eq!(
        parsed["history"][2],
        serde_json::json!({"kind":"ToolResult","step":2,"tool":{"name":"add","ok":true,"value":5}})
    );
    assert_eq!(
        parsed["history"][3],
        serde_json::json!({"kind":"ToolResult","step":3,"tool":{"name":"add","ok":false,"error":"overflow"}})
    );

    let mut small_hist = cfg.clone();
    small_hist.max_history_events = 2;
    assert_eq!(
        encode_request(&small_hist, "task", &history),
        Err(ProviderError::RequestTooLarge)
    );

    let mut small_body = cfg;
    small_body.max_request_bytes = 32;
    assert_eq!(
        encode_request(&small_body, "task", &history),
        Err(ProviderError::RequestTooLarge)
    );
}

#[test]
fn decode_response_accepts_valid_actions_and_rejects_adversarial_inputs() {
    assert_eq!(
        decode_response(br#"{"version":1,"action":"continue","value":"hi"}"#, 1024),
        Ok(Ok(Decision::Continue("hi".into())))
    );
    assert_eq!(
        decode_response(br#"{"version":1,"action":"finish","value":"done"}"#, 1024),
        Ok(Ok(Decision::Finish("done".into())))
    );
    let mut expected_args = BTreeMap::new();
    expected_args.insert("a".into(), Value::Integer(4));
    expected_args.insert("b".into(), Value::Integer(-2));
    assert_eq!(
        decode_response(
            br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":4,"b":-2}}}"#,
            1024
        ),
        Ok(Ok(Decision::Call(ToolCall {
            name: "add".into(),
            arguments: expected_args
        })))
    );
    for code in ["rate_limited", "unavailable", "invalid_request"] {
        let raw = format!(r#"{{"version":1,"action":"error","code":"{code}"}}"#);
        assert_eq!(
            decode_response(raw.as_bytes(), 1024),
            Ok(Err(code.into()))
        );
    }

    // Oversized response rejected before parsing.
    assert_eq!(
        decode_response(br#"{"version":1,"action":"finish","value":"toolong"}"#, 10),
        Err(ProviderError::ResponseTooLarge)
    );

    // Oversized value text (> MAX_TEXT_BYTES).
    let huge_val = format!(
        r#"{{"version":1,"action":"finish","value":"{}"}}"#,
        "x".repeat(MAX_TEXT_BYTES + 1)
    );
    assert_eq!(
        decode_response(huge_val.as_bytes(), MAX_BODY_BYTES),
        Err(ProviderError::InvalidResponse)
    );

    let bad_cases: &[&[u8]] = &[
        br#"{"version":2,"action":"finish","value":"no"}"#,
        br#"{"version":1,"version":1,"action":"finish","value":"dup"}"#,
        br#"{"version":1,"action":"finish","value":"x","extra":1}"#,
        br#"{"version":1,"action":"finish","value":"x","code":"rate_limited"}"#,
        br#"{"version":1,"action":"continue","value":123}"#,
        br#"{"version":1,"action":"error","code":"arbitrary_secret"}"#,
        br#"{"version":1,"action":"unknown","value":"x"}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1.5}}}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":null}}}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":[1]}}}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":{"nested":1}}}}"#,
        br#"{"version":1,"action":"call","call":{"version":2,"name":"add","arguments":{}}}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"BadName","arguments":{}}}"#,
        br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1,"a":2}}}"#,
        br#"{"version":1,"action":"finish","value":"ok"} trailing"#,
        &[0xff, 0xfe, 0xfd],
    ];
    for raw in bad_cases {
        assert_eq!(
            decode_response(raw, MAX_BODY_BYTES),
            Err(ProviderError::InvalidResponse),
            "should reject: {}",
            String::from_utf8_lossy(raw)
        );
    }
}

struct FakeTransport {
    responses: Mutex<VecDeque<Result<(u16, Vec<u8>), ProviderError>>>,
    seen_auth: Mutex<Vec<Option<String>>>,
}

impl FakeTransport {
    fn new(responses: Vec<Result<(u16, Vec<u8>), ProviderError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            seen_auth: Mutex::new(Vec::new()),
        })
    }
}

#[derive(Clone)]
struct SharedFake(Arc<FakeTransport>);

impl HttpTransport for SharedFake {
    fn post_json(
        &self,
        _url: &str,
        headers: &[(&str, String)],
        _body: &[u8],
        _timeout_ms: u64,
        _max_response_bytes: usize,
    ) -> Result<(u16, Vec<u8>), ProviderError> {
        let auth = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone());
        self.0.seen_auth.lock().unwrap().push(auth);
        self.0
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(ProviderError::TransportError))
    }
}

#[test]
fn http_model_injects_bearer_from_env_and_never_leaks_secrets_or_bodies() {
    const ENV_NAME: &str = "QUANTA_TEST_PROVIDER_KEY_P7";
    const SECRET: &str = "sk-test-secret-never-leak-9988";

    std::env::set_var(ENV_NAME, SECRET);
    let fake = FakeTransport::new(vec![
        Ok((200, br#"{"version":1,"action":"continue","value":"step1"}"#.to_vec())),
        Ok((200, br#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":7,"b":5}}}"#.to_vec())),
        Ok((200, br#"{"version":1,"action":"finish","value":"12"}"#.to_vec())),
    ]);
    let mut cfg = base_config("https://api.example.com/v1/decide");
    cfg.api_key_env = Some(ENV_NAME.into());
    let mut model = HttpModel::new(cfg.clone(), SharedFake(Arc::clone(&fake))).expect("new model");

    let mut reg = ToolRegistry::default();
    reg.enable("add").unwrap();
    let events = execute_with_tools(&mut model, "add 7 and 5", 4, &reg);
    assert_eq!(events.last().unwrap().kind, EventKind::Completed);
    assert_eq!(events.last().unwrap().value, "12");
    assert_eq!(events[2].tool.as_ref().unwrap().outcome, Ok(Value::Integer(12)));

    let auths = fake.seen_auth.lock().unwrap();
    assert_eq!(auths.len(), 3);
    assert!(auths.iter().all(|a| a.as_deref() == Some(&format!("Bearer {SECRET}"))));
    drop(auths);

    // HTTP 429 and 500 fail with content-free status string (no secret or body leaked).
    let fake_err = FakeTransport::new(vec![
        Ok((429, format!("rate limit body mentioning {SECRET}").into_bytes())),
        Ok((500, format!("internal error {SECRET}").into_bytes())),
        Ok((200, format!("garbage {SECRET}").into_bytes())),
    ]);
    let mut err_model = HttpModel::new(cfg.clone(), SharedFake(fake_err)).expect("new err model");
    let e429 = err_model.decide("x", &[]).unwrap_err();
    assert_eq!(e429, "http status 429");
    assert!(!e429.contains(SECRET));
    let e500 = err_model.decide("x", &[]).unwrap_err();
    assert_eq!(e500, "http status 500");
    assert!(!e500.contains(SECRET));
    let ebad = err_model.decide("x", &[]).unwrap_err();
    assert_eq!(ebad, "invalid response");
    assert!(!ebad.contains(SECRET));

    // Missing env var fails closed without calling transport.
    std::env::remove_var(ENV_NAME);
    let fake_unused = FakeTransport::new(vec![]);
    let mut missing_model =
        HttpModel::new(cfg, SharedFake(Arc::clone(&fake_unused))).expect("new missing model");
    assert_eq!(missing_model.decide("x", &[]), Err("missing credential".into()));
    assert!(fake_unused.seen_auth.lock().unwrap().is_empty());
}

fn spawn_scripted_http_server(
    responses: Vec<(u16, String, Duration)>,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        for (status, body, delay) in responses {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let reason = match status {
                200 => "OK",
                503 => "Service Unavailable",
                _ => "Status",
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (port, handle)
}

#[test]
fn loopback_http_transport_full_run_errors_and_timeouts() {
    let (port, handle) = spawn_scripted_http_server(vec![
        (200, r#"{"version":1,"action":"continue","value":"thinking"}"#.into(), Duration::ZERO),
        (200, r#"{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":10,"b":32}}}"#.into(), Duration::ZERO),
        (200, r#"{"version":1,"action":"finish","value":"42"}"#.into(), Duration::ZERO),
        (503, r#"{"version":1,"action":"error","code":"unavailable"}"#.into(), Duration::ZERO),
        (200, format!(r#"{{"version":1,"action":"finish","value":"{}"}}"#, "z".repeat(256)), Duration::ZERO),
        (200, r#"{"version":1,"action":"finish","value":"late"}"#.into(), Duration::from_millis(350)),
    ]);

    let url = format!("http://127.0.0.1:{port}/v1/decide");
    let mut cfg = base_config(&url);
    cfg.timeout_ms = 2_000;
    let mut model = HttpModel::new(cfg.clone(), LoopbackHttpTransport).expect("new model");

    let mut reg = ToolRegistry::default();
    reg.enable("add").unwrap();
    let events = execute_with_tools(&mut model, "compute", 4, &reg);
    assert_eq!(events.len(), 4);
    assert_eq!(events[1].kind, EventKind::Continued);
    assert_eq!(events[2].kind, EventKind::ToolResult);
    assert_eq!(events[2].tool.as_ref().unwrap().outcome, Ok(Value::Integer(42)));
    assert_eq!(events[3].kind, EventKind::Completed);
    assert_eq!(events[3].value, "42");

    // Non-200 -> HttpStatus(503) via HttpModel and LoopbackHttpTransport.
    let mut cfg_503 = base_config(&url);
    cfg_503.timeout_ms = 2_000;
    let mut model_503 = HttpModel::new(cfg_503, LoopbackHttpTransport).expect("new 503 model");
    assert_eq!(model_503.decide("compute", &[]), Err("http status 503".into()));

    // Oversized response -> ResponseTooLarge.
    let res_big = LoopbackHttpTransport.post_json(&url, &[], b"{}", 2_000, 64);
    assert_eq!(res_big, Err(ProviderError::ResponseTooLarge));

    // Read timeout -> Timeout.
    let res_timeout = LoopbackHttpTransport.post_json(&url, &[], b"{}", 60, 1024);
    assert_eq!(res_timeout, Err(ProviderError::Timeout));

    handle.join().expect("server thread finishes");

    // https:// and non-loopback hosts rejected cleanly.
    assert_eq!(
        LoopbackHttpTransport.post_json("https://127.0.0.1:443/x", &[], b"{}", 500, 1024),
        Err(ProviderError::UnsupportedScheme)
    );
    assert!(matches!(
        LoopbackHttpTransport.post_json("http://example.com:80/x", &[], b"{}", 500, 1024),
        Err(ProviderError::InvalidConfig(_))
    ));
}

#[test]
fn loopback_http_transport_rejects_chunked_encoding_and_handles_eof_body() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        // 1. Chunked response -> must be rejected with InvalidResponse.
        let (mut s1, _) = listener.accept().expect("accept 1");
        let mut buf = [0u8; 1024];
        let _ = s1.read(&mut buf);
        let _ = s1.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n",
        );
        let _ = s1.flush();

        // 2. EOF-terminated response within bound -> ok.
        let (mut s2, _) = listener.accept().expect("accept 2");
        let _ = s2.read(&mut buf);
        let _ = s2.write_all(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"version\":1,\"action\":\"finish\",\"value\":\"eof\"}",
        );
        let _ = s2.flush();
    });

    let url = format!("http://localhost:{port}/v1/decide");
    assert_eq!(
        LoopbackHttpTransport.post_json(&url, &[], b"{}", 2_000, 1024),
        Err(ProviderError::InvalidResponse)
    );
    let (status, body) =
        LoopbackHttpTransport.post_json(&url, &[], b"{}", 2_000, 1024).expect("eof body ok");
    assert_eq!(status, 200);
    assert_eq!(
        decode_response(&body, 1024),
        Ok(Ok(Decision::Finish("eof".into())))
    );

    handle.join().expect("server thread finishes");
}
