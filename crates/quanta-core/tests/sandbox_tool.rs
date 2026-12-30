use quanta_core::sandbox::{
    CgroupLimits, ReadOnlyBind, SandboxPolicy, SeccompPolicy, SymlinkSpec, DEFAULT_TMPFS_BYTES,
};
use quanta_core::sandbox_tool::{
    encode_tool_call, parse_tool_result, SandboxedToolDispatcher, MAX_RESULT_BYTES,
};
use quanta_core::tools::{Field, RegistrationError, ToolCall, ToolDispatcher, ToolError, Value};
use quanta_core::wire::parse_tool_call;
use quanta_core::{execute_with_tools, Decision, EventKind, MockModel};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn worker_policy(bwrap_path: PathBuf, code: &str, cgroup: Option<CgroupLimits>) -> SandboxPolicy {
    SandboxPolicy {
        bwrap_path,
        program: PathBuf::from("/usr/bin/python3"),
        args: vec!["-I".into(), "-c".into(), code.into()],
        ro_binds: vec![ReadOnlyBind {
            source: PathBuf::from("/usr"),
            target: PathBuf::from("/usr"),
        }],
        symlinks: vec![
            SymlinkSpec {
                target: "usr/lib".into(),
                link_path: PathBuf::from("/lib"),
            },
            SymlinkSpec {
                target: "usr/lib64".into(),
                link_path: PathBuf::from("/lib64"),
            },
        ],
        env: vec![],
        tmpfs_bytes: DEFAULT_TMPFS_BYTES,
        timeout_ms: 5_000,
        max_stdout_bytes: MAX_RESULT_BYTES,
        max_stderr_bytes: 16 * 1024,
        stdin_bytes: None,
        seccomp: SeccompPolicy::ComputeNoNetNoSpawn,
        cgroup,
    }
}

#[test]
fn request_encoding_round_trips_through_wire_decoder() {
    let mut args = BTreeMap::new();
    args.insert("a".into(), Value::Integer(19));
    args.insert("b".into(), Value::Integer(23));
    let call = ToolCall {
        name: "add".into(),
        arguments: args,
    };
    let encoded = encode_tool_call(&call).expect("encode ok");
    assert_eq!(parse_tool_call(&encoded).expect("wire decode ok"), call);

    let bad = ToolCall {
        name: "BadName".into(),
        arguments: BTreeMap::new(),
    };
    assert!(encode_tool_call(&bad).is_err());

    let mut huge_args = BTreeMap::new();
    huge_args.insert("text".into(), Value::Text("x".repeat(4097)));
    assert!(encode_tool_call(&ToolCall {
        name: "echo".into(),
        arguments: huge_args,
    })
    .is_err());
}

#[test]
fn result_decoding_is_strict_and_bounded() {
    assert_eq!(
        parse_tool_result(br#"{"version":1,"ok":true,"value":"hi"}"#, Field::Text { max_bytes: 4 }),
        Ok(Ok(Value::Text("hi".into())))
    );
    assert_eq!(
        parse_tool_result(br#"{"version":1,"ok":true,"value":42}"#, Field::Integer),
        Ok(Ok(Value::Integer(42)))
    );
    assert_eq!(
        parse_tool_result(br#"{"version":1,"ok":true,"value":true}"#, Field::Boolean),
        Ok(Ok(Value::Boolean(true)))
    );
    assert_eq!(
        parse_tool_result(br#"{"version":1,"ok":false,"error":"overflow"}"#, Field::Integer),
        Ok(Err(ToolError::Overflow))
    );

    for bad in [
        br#"{"version":2,"ok":true,"value":1}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":"toolong"}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":true}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":1.5}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":null}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":[]}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":{}}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":1,"extra":2}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":1,"value":2}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":1,"error":"overflow"}"#.as_slice(),
        br#"{"version":1,"ok":false,"error":"arbitrary"}"#.as_slice(),
        br#"{"version":1,"ok":1,"value":1}"#.as_slice(),
        br#"{"version":1,"ok":true,"value":1} trailing"#.as_slice(),
        &[0xff, 0xfe],
    ] {
        let expected = if bad == br#"{"version":1,"ok":true,"value":"toolong"}"#.as_slice() {
            Field::Text { max_bytes: 3 }
        } else {
            Field::Integer
        };
        assert!(parse_tool_result(bad, expected).is_err(), "accepted: {:?}", bad);
    }

    let oversized = vec![b' '; MAX_RESULT_BYTES + 1];
    assert!(parse_tool_result(&oversized, Field::Integer).is_err());
}

#[test]
fn registration_and_prelaunch_validation_fail_closed() {
    let mut disp = SandboxedToolDispatcher::default();
    let mut schema = BTreeMap::new();
    schema.insert("a".into(), Field::Integer);

    let mut disabled = worker_policy(PathBuf::from("/usr/bin/bwrap"), "pass", None);
    disabled.seccomp = SeccompPolicy::Disabled;
    assert_eq!(
        disp.register("add", schema.clone(), Field::Integer, disabled),
        Err(RegistrationError::InvalidSchema)
    );

    let policy = worker_policy(PathBuf::from("/nonexistent/bwrap"), "pass", None);
    disp.register("add", schema.clone(), Field::Integer, policy.clone())
        .expect("valid registration");
    assert_eq!(
        disp.register("add", schema, Field::Integer, policy),
        Err(RegistrationError::Duplicate)
    );

    assert_eq!(
        disp.dispatch(&ToolCall {
            name: "other".into(),
            arguments: BTreeMap::new(),
        }),
        Err(ToolError::UnknownTool)
    );
    assert_eq!(
        disp.dispatch(&ToolCall {
            name: "add".into(),
            arguments: BTreeMap::new(),
        }),
        Err(ToolError::InvalidArguments)
    );
}

#[test]
fn live_sandboxed_tool_dispatch_end_to_end() {
    let Some(bwrap) = std::env::var_os("QUANTA_TEST_BWRAP").map(PathBuf::from) else {
        return;
    };
    let systemd_run = PathBuf::from("/usr/bin/systemd-run");
    let cgroup = systemd_run.is_file().then(|| CgroupLimits {
        systemd_run_path: systemd_run,
        memory_max_bytes: 64 * 1024 * 1024,
        cpu_quota_percent: 50,
        tasks_max: 8,
    });

    let add_worker = r#"
import json, sys
req = json.loads(sys.stdin.read())
a, b = req["arguments"]["a"], req["arguments"]["b"]
s = a + b
if s < -(1 << 63) or s >= (1 << 63):
    print(json.dumps({"version": 1, "ok": False, "error": "overflow"}))
else:
    print(json.dumps({"version": 1, "ok": True, "value": s}))
"#;

    let mut add_schema = BTreeMap::new();
    add_schema.insert("a".into(), Field::Integer);
    add_schema.insert("b".into(), Field::Integer);

    let mut disp = SandboxedToolDispatcher::default();
    disp.register(
        "add",
        add_schema,
        Field::Integer,
        worker_policy(bwrap.clone(), add_worker, cgroup.clone()),
    )
    .expect("register add");
    disp.register(
        "net_try",
        BTreeMap::new(),
        Field::Integer,
        worker_policy(
            bwrap.clone(),
            "import socket; socket.socket(); print('{\"version\":1,\"ok\":true,\"value\":1}')",
            cgroup.clone(),
        ),
    )
    .expect("register net_try");
    disp.register(
        "flood",
        BTreeMap::new(),
        Field::Integer,
        worker_policy(
            bwrap.clone(),
            "import sys; sys.stdout.write('A' * 65536)",
            cgroup.clone(),
        ),
    )
    .expect("register flood");
    disp.register(
        "bad_type",
        BTreeMap::new(),
        Field::Integer,
        worker_policy(
            bwrap.clone(),
            "print('{\"version\":1,\"ok\":true,\"value\":\"oops\"}')",
            cgroup.clone(),
        ),
    )
    .expect("register bad_type");
    let mut timeout_pol = worker_policy(
        bwrap.clone(),
        "import time; time.sleep(10)",
        cgroup.clone(),
    );
    timeout_pol.timeout_ms = 250;
    disp.register("hang", BTreeMap::new(), Field::Integer, timeout_pol)
        .expect("register hang");
    let has_cgroup = cgroup.is_some();
    if has_cgroup {
        disp.register(
            "oom",
            BTreeMap::new(),
            Field::Integer,
            worker_policy(
                bwrap,
                "x = bytearray(128 * 1024 * 1024); print(len(x))",
                cgroup,
            ),
        )
        .expect("register oom");
    }

    let mut ok_args = BTreeMap::new();
    ok_args.insert("a".into(), Value::Integer(19));
    ok_args.insert("b".into(), Value::Integer(23));
    let mut ovf_args = BTreeMap::new();
    ovf_args.insert("a".into(), Value::Integer(i64::MAX));
    ovf_args.insert("b".into(), Value::Integer(1));

    let mut model = MockModel::new(vec![
        Ok(Decision::Call(ToolCall {
            name: "add".into(),
            arguments: ok_args,
        })),
        Ok(Decision::Call(ToolCall {
            name: "add".into(),
            arguments: ovf_args,
        })),
        Ok(Decision::Finish("done".into())),
    ]);
    let events = execute_with_tools(&mut model, "calc", 4, &disp);
    assert_eq!(events[1].kind, EventKind::ToolResult);
    assert_eq!(events[1].tool.as_ref().unwrap().outcome, Ok(Value::Integer(42)));
    assert_eq!(events[2].tool.as_ref().unwrap().outcome, Err(ToolError::Overflow));
    assert_eq!(events[3].kind, EventKind::Completed);

    for failing in ["net_try", "flood", "bad_type", "hang"] {
        assert_eq!(
            disp.dispatch(&ToolCall {
                name: failing.into(),
                arguments: BTreeMap::new(),
            }),
            Err(ToolError::InvalidResult),
            "{failing} should return InvalidResult"
        );
    }
    if has_cgroup {
        assert_eq!(
            disp.dispatch(&ToolCall {
                name: "oom".into(),
                arguments: BTreeMap::new(),
            }),
            Err(ToolError::InvalidResult)
        );
    }
}

#[test]
fn request_limit_counts_encoded_bytes_across_fields() {
    use quanta_core::wire::MAX_WIRE_BYTES;

    let mut call = ToolCall {
        name: "echo".into(),
        arguments: BTreeMap::new(),
    };
    for key in ["a", "b", "c"] {
        call.arguments.insert(key.into(), Value::Text("x".repeat(4096)));
    }
    call.arguments.insert("d".into(), Value::Text(String::new()));
    let remaining = MAX_WIRE_BYTES - encode_tool_call(&call).unwrap().len();
    call.arguments.insert("d".into(), Value::Text("y".repeat(remaining)));
    let encoded = encode_tool_call(&call).unwrap();
    assert_eq!(encoded.len(), MAX_WIRE_BYTES);
    assert_eq!(parse_tool_call(&encoded).unwrap(), call);

    // A newline needs two bytes on the wire even at the same decoded length.
    let escaped = "y".repeat(remaining - 1) + "\n";
    call.arguments.insert("d".into(), Value::Text(escaped));
    assert!(encode_tool_call(&call).is_err());
}

#[test]
fn result_limits_apply_to_frame_and_decoded_utf8() {
    let field = Field::Text { max_bytes: 4 };
    let mut frame = br#"{"version":1,"ok":true,"value":"\ud83d\ude80"}"#.to_vec();
    frame.resize(MAX_RESULT_BYTES, b' ');
    assert_eq!(
        parse_tool_result(&frame, field),
        Ok(Ok(Value::Text("\u{1f680}".into())))
    );
    assert!(parse_tool_result(&frame, Field::Text { max_bytes: 3 }).is_err());
    frame.push(b' ');
    assert!(parse_tool_result(&frame, field).is_err());
}

#[test]
fn incomplete_or_concatenated_results_are_rejected() {
    for frame in [
        br#"{"version":1,"ok":true,"value":42}"#.as_slice(),
        br#"{"version":1,"ok":false,"error":"overflow"}"#.as_slice(),
    ] {
        assert!(parse_tool_result(frame, Field::Integer).is_ok());
        for end in 0..frame.len() {
            assert!(parse_tool_result(&frame[..end], Field::Integer).is_err(), "cut at {end}");
        }
        assert!(parse_tool_result(&frame.repeat(2), Field::Integer).is_err());
    }
}

#[test]
fn live_worker_response_framing_and_exit_status() {
    let Some(bwrap) = std::env::var_os("QUANTA_TEST_BWRAP").map(PathBuf::from) else {
        return;
    };
    let worker = r#"
import json, sys
mode = json.load(sys.stdin)["arguments"]["mode"]
frame = b'{"version":1,"ok":true,"value":42}'
out = sys.stdout.buffer
if mode == "split":
    out.write(frame[:10])
    out.flush()
    out.write(frame[10:])
elif mode == "exact":
    out.write(frame.ljust(8192))
elif mode == "over":
    out.write(frame.ljust(8193))
elif mode == "duplicate":
    out.write(frame * 2)
elif mode == "partial":
    out.write(frame[:-1])
elif mode == "failed":
    out.write(frame)
    out.flush()
    sys.exit(17)
elif mode == "stderr":
    sys.stderr.buffer.write(frame)
"#;
    let mut dispatcher = SandboxedToolDispatcher::default();
    dispatcher.register(
        "reply",
        BTreeMap::from([("mode".into(), Field::Text { max_bytes: 16 })]),
        Field::Integer,
        worker_policy(bwrap, worker, None),
    ).unwrap();
    let dispatch = |mode: &str| dispatcher.dispatch(&ToolCall {
        name: "reply".into(),
        arguments: BTreeMap::from([("mode".into(), Value::Text(mode.into()))]),
    });
    assert_eq!(dispatch("exact"), Ok(Value::Integer(42)));
    for mode in ["over", "duplicate", "partial", "failed", "stderr"] {
        assert_eq!(dispatch(mode), Err(ToolError::InvalidResult), "{mode}");
    }
    assert_eq!(dispatch("split"), Ok(Value::Integer(42)));
}

#[test]
fn seeded_ipc_round_trips() {
    // Fixed seed keeps generated protocol examples reproducible across platforms.
    let mut state = 0x11ae_615d_720c_5e91_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let alphabet = ['a', ' ', '"', '\\', '\n', '\t', '\0', '\u{301}', '\u{20ac}', '\u{1f680}'];
    for case in 0..4096 {
        let length = (next() % 129) as usize;
        let text: String = (0..length)
            .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
            .collect();
        let number = next() as i64;
        let flag = next() & 1 == 1;
        let call = ToolCall {
            name: "sample".into(),
            arguments: BTreeMap::from([
                ("text".into(), Value::Text(text.clone())),
                ("number".into(), Value::Integer(number)),
                ("flag".into(), Value::Boolean(flag)),
            ]),
        };
        let request = encode_tool_call(&call).unwrap();
        assert_eq!(parse_tool_call(&request).unwrap(), call, "request {case}");

        let values = [
            (Field::Text { max_bytes: 512 }, serde_json::json!(text), Value::Text(text)),
            (Field::Integer, serde_json::json!(number), Value::Integer(number)),
            (Field::Boolean, serde_json::json!(flag), Value::Boolean(flag)),
        ];
        for (field, scalar, expected) in values {
            let reply = serde_json::json!({"version": 1, "ok": true, "value": scalar});
            let mut bytes = serde_json::to_vec(&reply).unwrap();
            // JSON allows insignificant whitespace around the document.
            bytes.extend_from_slice(&b" \t\r\n"[..(next() % 5) as usize]);
            assert_eq!(parse_tool_result(&bytes, field), Ok(Ok(expected)), "reply {case}");
        }
    }
}

#[test]
fn result_envelopes_require_complete_unambiguous_fields() {
    // Pair each invalid fixture with the schema that would accept its valid counterpart.
    for (label, frame) in [
        ("missing version", r#"{"ok":true,"value":42}"#),
        ("missing flag", r#"{"version":1,"value":42}"#),
        ("missing success value", r#"{"version":1,"ok":true}"#),
        ("missing error code", r#"{"version":1,"ok":false}"#),
        ("value on failure", r#"{"version":1,"ok":false,"value":42}"#),
        ("error on success", r#"{"version":1,"ok":true,"error":"overflow"}"#),
        ("duplicate version", r#"{"version":1,"version":1,"ok":true,"value":42}"#),
        ("duplicate flag", r#"{"version":1,"ok":false,"ok":true,"value":42}"#),
        ("duplicate error", r#"{"version":1,"ok":false,"error":"overflow","error":"overflow"}"#),
        ("numeric code", r#"{"version":1,"ok":false,"error":1}"#),
        ("string version", r#"{"version":"1","ok":true,"value":42}"#),
        ("string flag", r#"{"version":1,"ok":"true","value":42}"#),
        ("extra error field", r#"{"version":1,"ok":false,"error":"overflow","detail":1}"#),
        ("integer above range", r#"{"version":1,"ok":true,"value":9223372036854775808}"#),
        ("integer below range", r#"{"version":1,"ok":true,"value":-9223372036854775809}"#),
    ] {
        assert!(parse_tool_result(frame.as_bytes(), Field::Integer).is_err(), "{label}");
    }
    for number in [i64::MIN, i64::MAX] {
        let frame = serde_json::json!({"version": 1, "ok": true, "value": number});
        assert_eq!(
            parse_tool_result(&serde_json::to_vec(&frame).unwrap(), Field::Integer),
            Ok(Ok(Value::Integer(number)))
        );
    }
}
