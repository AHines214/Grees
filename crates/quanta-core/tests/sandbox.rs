use quanta_core::sandbox::{
    build_bwrap_args, build_bwrap_args_with_seccomp_fd, build_seccomp_bpf, build_systemd_scope_args,
    parse_quanta_scope_pid, reap_orphan_scopes, run_bwrap, CgroupLimits, OutputStream, ReadOnlyBind,
    SandboxError, SandboxPolicy, SeccompPolicy, SymlinkSpec, DEFAULT_TMPFS_BYTES, MAX_ARGS,
    MAX_MEMORY_MAX_BYTES, MAX_OUTPUT_BYTES, MAX_SECCOMP_SYSCALLS, MAX_TASKS_MAX, MAX_TIMEOUT_MS,
    MAX_TMPFS_BYTES, MIN_MEMORY_MAX_BYTES, MIN_TASKS_MAX,
};
use std::path::PathBuf;

fn base_policy(bwrap_path: PathBuf) -> SandboxPolicy {
    SandboxPolicy {
        bwrap_path,
        program: PathBuf::from("/usr/bin/python3"),
        args: vec!["-I".into(), "-c".into(), "print('ok')".into()],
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
        max_stdout_bytes: 64 * 1024,
        max_stderr_bytes: 64 * 1024,
        stdin_bytes: None,
        seccomp: SeccompPolicy::Disabled,
        cgroup: None,
    }
}

#[test]
fn build_args_enforces_required_isolation_flags() {
    let mut policy = base_policy(PathBuf::from("/usr/bin/bwrap"));
    policy.env.push(("QUANTA_PROBE".into(), "ok".into()));
    let argv = build_bwrap_args(&policy).expect("valid policy");
    for required in [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup",
        "--disable-userns",
        "--assert-userns-disabled",
        "--new-session",
        "--die-with-parent",
        "--clearenv",
        "--proc",
        "--dev",
        "--size",
        "--tmpfs",
        "--chdir",
        "--setenv",
        "--",
    ] {
        assert!(argv.iter().any(|a| a == required), "missing flag {required}");
    }
    let sep = argv.iter().position(|a| a == "--").expect("separator");
    assert_eq!(&argv[sep + 1..], &["/usr/bin/python3", "-I", "-c", "print('ok')"]);

    let mut sec = base_policy(PathBuf::from("/usr/bin/bwrap"));
    sec.seccomp = SeccompPolicy::ComputeNoNetNoSpawn;
    assert!(matches!(build_bwrap_args(&sec), Err(SandboxError::InvalidPolicy(_))));
    assert!(matches!(
        build_bwrap_args_with_seccomp_fd(&sec, Some(2)),
        Err(SandboxError::InvalidPolicy(_))
    ));
    let sec_argv = build_bwrap_args_with_seccomp_fd(&sec, Some(7)).expect("seccomp fd accepted");
    let pos = sec_argv.iter().position(|a| a == "--seccomp").expect("seccomp flag");
    assert_eq!(sec_argv[pos + 1], "7");
    assert!(matches!(
        build_bwrap_args_with_seccomp_fd(&policy, Some(7)),
        Err(SandboxError::InvalidPolicy(_))
    ));
}

#[test]
fn seccomp_bpf_builder_validates_and_denies_dangerous_syscalls() {
    assert_eq!(build_seccomp_bpf(&SeccompPolicy::Disabled).unwrap(), None);
    assert!(matches!(
        build_seccomp_bpf(&SeccompPolicy::CustomAllowlist(vec![])),
        Err(SandboxError::InvalidPolicy(_))
    ));
    assert!(matches!(
        build_seccomp_bpf(&SeccompPolicy::CustomAllowlist(
            (0..=(MAX_SECCOMP_SYSCALLS as u32)).collect()
        )),
        Err(SandboxError::InvalidPolicy(_))
    ));

    #[cfg(target_arch = "x86_64")]
    {
        let bpf = build_seccomp_bpf(&SeccompPolicy::ComputeNoNetNoSpawn)
            .expect("bpf built")
            .expect("some bpf");
        assert_eq!(bpf.len() % 8, 0);
        // Decode `k` values of BPF_JMP_JEQ_K instructions after the arch header.
        let mut allowed = Vec::new();
        for chunk in bpf.chunks_exact(8).skip(4) {
            let code = u16::from_ne_bytes([chunk[0], chunk[1]]);
            let k = u32::from_ne_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            if code == 0x15 {
                allowed.push(k);
            }
        }
        // Dangerous x86_64 syscalls must never appear in ComputeNoNetNoSpawn.
        for denied in [41, 42, 49, 56, 57, 58, 101, 165, 272, 308, 321, 425, 435] {
            assert!(!allowed.contains(&denied), "syscall {denied} should be denied");
        }
        // Final two instructions must be RET EPERM then RET ALLOW.
        let tail: Vec<_> = bpf.chunks_exact(8).rev().take(2).collect();
        assert_eq!(u32::from_ne_bytes([tail[1][4], tail[1][5], tail[1][6], tail[1][7]]), 0x0005_0001);
        assert_eq!(u32::from_ne_bytes([tail[0][4], tail[0][5], tail[0][6], tail[0][7]]), 0x7fff_0000);
    }
}

#[test]
fn cgroup_scope_args_validate_bounds() {
    let valid = CgroupLimits {
        systemd_run_path: PathBuf::from("/usr/bin/systemd-run"),
        memory_max_bytes: 64 * 1024 * 1024,
        cpu_quota_percent: 50,
        tasks_max: 8,
    };
    let argv = build_systemd_scope_args("quanta-sbx-1-0.scope", &valid).expect("valid scope");
    assert!(argv.contains(&"--user".into()));
    assert!(argv.contains(&"--scope".into()));
    assert!(argv.contains(&"MemoryMax=67108864".into()));
    assert!(argv.contains(&"MemorySwapMax=0".into()));
    assert!(argv.contains(&"CPUQuota=50%".into()));
    assert!(argv.contains(&"TasksMax=8".into()));
    assert_eq!(argv.last().map(String::as_str), Some("--"));

    assert!(build_systemd_scope_args("bad.service", &valid).is_err());
    let mut bad = valid.clone();
    bad.systemd_run_path = PathBuf::from("systemd-run");
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad = valid.clone();
    bad.memory_max_bytes = MIN_MEMORY_MAX_BYTES - 1;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad.memory_max_bytes = MAX_MEMORY_MAX_BYTES + 1;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad = valid.clone();
    bad.cpu_quota_percent = 0;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad.cpu_quota_percent = 101;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad = valid;
    bad.tasks_max = MIN_TASKS_MAX - 1;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
    bad.tasks_max = MAX_TASKS_MAX + 1;
    assert!(build_systemd_scope_args("quanta-sbx-1-0.scope", &bad).is_err());
}

#[test]
fn invalid_policies_fail_closed() {
    let mut p = base_policy(PathBuf::from("bwrap"));
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.program = PathBuf::from("python3");
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.ro_binds[0].source = PathBuf::from("usr");
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.args.push("bad\0arg".into());
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.args = vec!["x".into(); MAX_ARGS + 1];
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.env = vec![("BAD=KEY".into(), "1".into())];
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.env = vec![("DUP".into(), "1".into()), ("DUP".into(), "2".into())];
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.timeout_ms = 0;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p.timeout_ms = MAX_TIMEOUT_MS + 1;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.tmpfs_bytes = 0;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p.tmpfs_bytes = MAX_TMPFS_BYTES + 1;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.max_stdout_bytes = MAX_OUTPUT_BYTES + 1;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));

    p = base_policy(PathBuf::from("/usr/bin/bwrap"));
    p.max_stderr_bytes = MAX_OUTPUT_BYTES + 1;
    assert!(matches!(build_bwrap_args(&p), Err(SandboxError::InvalidPolicy(_))));
}

#[test]
fn missing_bwrap_never_falls_back() {
    let policy = base_policy(PathBuf::from("/nonexistent/quanta/bwrap"));
    let err = run_bwrap(&policy).expect_err("must fail closed");
    if cfg!(target_os = "linux") {
        assert!(matches!(err, SandboxError::LaunchFailed(_)), "got {err:?}");
    } else {
        assert_eq!(err, SandboxError::UnsupportedPlatform);
    }
}

fn live_bwrap() -> Option<PathBuf> {
    std::env::var_os("QUANTA_TEST_BWRAP").map(PathBuf::from)
}

#[test]
fn live_bwrap_isolation_and_bounds() {
    let Some(bwrap) = live_bwrap() else {
        return;
    };
    let mut host_ns = Vec::new();
    for ns in ["user", "mnt", "pid", "net", "ipc", "uts", "cgroup"] {
        let link = std::fs::read_link(format!("/proc/self/ns/{ns}")).expect("read host ns");
        host_ns.push(link.to_string_lossy().into_owned());
    }
    let marker = format!("/tmp/quanta-sandbox-test-{}", std::process::id());
    std::fs::write(&marker, b"secret").expect("create marker");
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(marker.clone());

    let probe = r#"
import os, socket, subprocess, sys
names = ("user", "mnt", "pid", "net", "ipc", "uts", "cgroup")
marker = sys.argv[1]
hosts = sys.argv[2:]
for name, host in zip(names, hosts):
    assert os.readlink("/proc/self/ns/" + name) != host, name
assert not os.path.exists(marker), "marker visible"
assert os.environ.get("QUANTA_PROBE") == "ok"
assert "HOME" not in os.environ
assert os.statvfs("/usr").f_flag & os.ST_RDONLY
with open("/tmp/w", "w", encoding="utf-8") as f:
    f.write("ok")
os.unlink("/tmp/w")
assert {name for _, name in socket.if_nameindex()} == {"lo"}
caps = next(line for line in open("/proc/self/status") if line.startswith("CapEff:"))
assert int(caps.split()[1], 16) == 0, caps
nested = subprocess.run(["/usr/bin/unshare", "--user", "--map-root-user", "/usr/bin/true"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
assert nested.returncode != 0
print("isolated")
"#;

    let mut policy = base_policy(bwrap.clone());
    policy.env.push(("QUANTA_PROBE".into(), "ok".into()));
    policy.args = vec!["-I".into(), "-c".into(), probe.into(), marker];
    policy.args.extend(host_ns);
    let out = run_bwrap(&policy).expect("isolated probe succeeds");
    assert_eq!(out.exit_code, Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "isolated");

    // Timeout kills sleeping child.
    let mut timeout_policy = base_policy(bwrap.clone());
    timeout_policy.timeout_ms = 250;
    timeout_policy.args = vec!["-I".into(), "-c".into(), "import time; time.sleep(10)".into()];
    assert_eq!(run_bwrap(&timeout_policy), Err(SandboxError::Timeout));

    // Stdout flooding trips cap.
    let mut out_policy = base_policy(bwrap.clone());
    out_policy.max_stdout_bytes = 1024;
    out_policy.args = vec!["-I".into(), "-c".into(), "import sys; sys.stdout.write('A' * 65536)".into()];
    assert_eq!(
        run_bwrap(&out_policy),
        Err(SandboxError::OutputLimitExceeded {
            stream: OutputStream::Stdout
        })
    );

    // Stderr flooding trips cap.
    let mut err_policy = base_policy(bwrap.clone());
    err_policy.max_stderr_bytes = 512;
    err_policy.args = vec!["-I".into(), "-c".into(), "import sys; sys.stderr.write('E' * 65536)".into()];
    assert_eq!(
        run_bwrap(&err_policy),
        Err(SandboxError::OutputLimitExceeded {
            stream: OutputStream::Stderr
        })
    );

    // Non-zero exit code reported cleanly.
    let mut exit_policy = base_policy(bwrap.clone());
    exit_policy.args = vec!["-I".into(), "-c".into(), "import sys; sys.exit(7)".into()];
    let exit_out = run_bwrap(&exit_policy).expect("nonzero exit returned");
    assert_eq!(exit_out.exit_code, Some(7));

    // tmpfs size cap enforced by kernel.
    let mut tmpfs_policy = base_policy(bwrap);
    tmpfs_policy.tmpfs_bytes = 1024 * 1024;
    tmpfs_policy.args = vec![
        "-I".into(),
        "-c".into(),
        "import errno\ntry:\n  open('/tmp/big', 'wb').write(b'x' * (4 * 1024 * 1024))\nexcept OSError as e:\n  assert e.errno == errno.ENOSPC\n  print('enospc')\nelse:\n  raise AssertionError('write succeeded')".into(),
    ];
    let tmpfs_out = run_bwrap(&tmpfs_policy).expect("tmpfs bound probe");
    assert_eq!(tmpfs_out.exit_code, Some(0), "stderr: {}", String::from_utf8_lossy(&tmpfs_out.stderr));
    assert_eq!(String::from_utf8_lossy(&tmpfs_out.stdout).trim(), "enospc");
}

#[test]
fn live_bwrap_seccomp_and_cgroup_enforcement() {
    let Some(bwrap) = live_bwrap() else {
        return;
    };
    let systemd_run = PathBuf::from("/usr/bin/systemd-run");
    if !systemd_run.is_file() {
        return;
    }

    let cgroup = CgroupLimits {
        systemd_run_path: systemd_run,
        memory_max_bytes: 64 * 1024 * 1024,
        cpu_quota_percent: 50,
        tasks_max: 8,
    };

    // Combined: namespaces + default-deny seccomp + pre-exec delegated cgroup v2 scope.
    let probe = r#"
import ctypes, errno, os
assert "HOME" not in os.environ
assert "XDG_RUNTIME_DIR" not in os.environ
assert "DBUS_SESSION_BUS_ADDRESS" not in os.environ
status = dict(line.split(":", 1) for line in open("/proc/self/status") if ":" in line)
assert status["Seccomp"].strip() == "2", status["Seccomp"]
assert int(status["CapEff"].strip(), 16) == 0, status["CapEff"]
# Confirm no leaked BPF file descriptor remains open in worker.
fds = sorted(int(x) for x in os.listdir("/proc/self/fd"))
for fd in fds:
    if fd > 2:
        try:
            target = os.readlink(f"/proc/self/fd/{fd}")
        except FileNotFoundError:
            continue  # dirfd opened by os.listdir itself is already closed
        assert "bpf" not in target and "quanta-seccomp" not in target, target
# Verify blocked syscalls all fail with EPERM.
lib = ctypes.CDLL(None, use_errno=True)
lib.syscall.restype = ctypes.c_long
for nr in (41, 56, 57, 58, 101, 165, 272, 308, 321, 425, 435):
    res = lib.syscall(nr)
    err = ctypes.get_errno()
    assert res == -1 and err == errno.EPERM, (nr, res, err)
# Verify compute + tmpfs I/O still works inside the locked policy.
with open("/tmp/calc", "w", encoding="utf-8") as f:
    f.write(str(sum(range(100))))
assert open("/tmp/calc", encoding="utf-8").read() == "4950"
os.unlink("/tmp/calc")
print("seccomp_cgroup_ok")
"#;

    let mut policy = base_policy(bwrap.clone());
    policy.seccomp = SeccompPolicy::ComputeNoNetNoSpawn;
    policy.cgroup = Some(cgroup.clone());
    // Starting a user scope and Python under CPU emulation can exceed five seconds.
    // The dedicated timeout check below retains its short deadline.
    policy.timeout_ms = 20_000;
    policy.args = vec!["-I".into(), "-c".into(), probe.into()];
    let out = run_bwrap(&policy).expect("combined seccomp+cgroup probe");
    assert_eq!(out.exit_code, Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "seccomp_cgroup_ok");

    // Verify cgroup MemoryMax=64MiB kills a 128MiB allocation (no swap).
    let mut oom_policy = base_policy(bwrap.clone());
    oom_policy.timeout_ms = policy.timeout_ms;
    oom_policy.seccomp = SeccompPolicy::ComputeNoNetNoSpawn;
    oom_policy.cgroup = Some(cgroup.clone());
    oom_policy.args = vec![
        "-I".into(),
        "-c".into(),
        "x = bytearray(128 * 1024 * 1024); print(len(x))".into(),
    ];
    let oom_out = run_bwrap(&oom_policy).expect("oom probe completed");
    assert!(
        oom_out.exit_code == Some(137) || oom_out.exit_code.is_none(),
        "expected OOM SIGKILL (137 or None), got {:?}, stderr: {}",
        oom_out.exit_code,
        String::from_utf8_lossy(&oom_out.stderr)
    );

    // Verify timeout stops the process and scope cleanly.
    let mut timeout_policy = base_policy(bwrap);
    timeout_policy.seccomp = SeccompPolicy::ComputeNoNetNoSpawn;
    timeout_policy.cgroup = Some(cgroup);
    timeout_policy.timeout_ms = 300;
    timeout_policy.args = vec!["-I".into(), "-c".into(), "import time; time.sleep(10)".into()];
    assert_eq!(run_bwrap(&timeout_policy), Err(SandboxError::Timeout));
}

#[test]
fn parse_quanta_scope_pid_is_strict() {
    assert_eq!(parse_quanta_scope_pid("quanta-sbx-12345-0.scope"), Some(12345));
    assert_eq!(parse_quanta_scope_pid("quanta-sbx-1-99.scope"), Some(1));
    assert_eq!(parse_quanta_scope_pid("quanta-sbx-4294967295-18446744073709551615.scope"), Some(u32::MAX));

    for invalid in [
        "",
        "other-123-0.scope",
        "quanta-sbx-123-0.service",
        "quanta-sbx-123-0.scope.extra",
        "quanta-sbx-123-0-1.scope",
        "quanta-sbx-123.scope",
        "quanta-sbx-0-0.scope",
        "quanta-sbx-012-0.scope",
        "quanta-sbx-4294967296-0.scope",
        "quanta-sbx-123-18446744073709551616.scope",
        "quanta-sbx-abc-0.scope",
        "quanta-sbx-123-abc.scope",
        "quanta-sbx-+123-0.scope",
        "quanta-sbx--123-0.scope",
        "quanta-sbx-123-0/bad.scope",
        "quanta-sbx-../123-0.scope",
        "quanta-sbx-123- 0.scope",
    ] {
        assert_eq!(parse_quanta_scope_pid(invalid), None, "expected None for {invalid:?}");
    }

    let overly_long = format!("quanta-sbx-1-{}.scope", "1".repeat(90));
    assert_eq!(parse_quanta_scope_pid(&overly_long), None);
}

#[test]
fn reap_orphan_scopes_rejects_invalid_systemctl_path() {
    let rel = reap_orphan_scopes(&PathBuf::from("systemctl")).expect_err("relative path must fail");
    if cfg!(target_os = "linux") {
        assert!(matches!(rel, SandboxError::InvalidPolicy(_)), "got {rel:?}");
    } else {
        assert_eq!(rel, SandboxError::UnsupportedPlatform);
    }

    let missing = reap_orphan_scopes(&PathBuf::from("/nonexistent/quanta/systemctl"))
        .expect_err("missing path must fail");
    if cfg!(target_os = "linux") {
        assert!(matches!(missing, SandboxError::LaunchFailed(_)), "got {missing:?}");
    } else {
        assert_eq!(missing, SandboxError::UnsupportedPlatform);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reap_orphan_scopes_checks_exit_status_and_skips_live_or_nonmatching() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static FAKE_SEQ: AtomicU64 = AtomicU64::new(0);
    struct DirCleanup(PathBuf);
    impl Drop for DirCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let make_script = |label: &str, body: &str| -> (DirCleanup, PathBuf, PathBuf) {
        let n = FAKE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quanta-fake-systemctl-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fake systemctl dir");
        let log_path = dir.join("calls.log");
        let script_path = dir.join("systemctl");
        let content = body.replace("__LOG__", &log_path.to_string_lossy());
        fs::write(&script_path, content).expect("write fake systemctl");
        let mut perms = fs::metadata(&script_path).expect("metadata").permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&script_path, perms).expect("chmod");
        (DirCleanup(dir), script_path, log_path)
    };

    let self_pid = std::process::id();
    let ok_body = format!(
        "#!/bin/sh\nif [ \"$2\" = \"list-units\" ]; then\n\
         echo \"quanta-sbx-999999999-0.scope loaded active running orphan active\"\n\
         echo \"quanta-sbx-999999998-1.scope loaded failed failed orphan failed\"\n\
         echo \"quanta-sbx-{self_pid}-2.scope loaded active running live scope\"\n\
         echo \"other-999999999-0.scope loaded active running non-quanta\"\n\
         exit 0\nfi\n\
         echo \"$2 $3\" >> __LOG__\nexit 0\n"
    );
    let (_ok_guard, ok_script, ok_log) = make_script("ok", &ok_body);
    let reaped = reap_orphan_scopes(&ok_script).expect("reap should succeed");
    assert_eq!(
        reaped,
        vec![
            "quanta-sbx-999999999-0.scope".to_string(),
            "quanta-sbx-999999998-1.scope".to_string(),
        ]
    );
    let log = fs::read_to_string(&ok_log).expect("read calls log");
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec![
            "stop quanta-sbx-999999999-0.scope",
            "reset-failed quanta-sbx-999999999-0.scope",
            "reset-failed quanta-sbx-999999998-1.scope",
        ]
    );

    let stop_fail_body = "#!/bin/sh\nif [ \"$2\" = \"list-units\" ]; then\n\
        echo \"quanta-sbx-999999999-0.scope loaded active running orphan\"\n\
        exit 0\nfi\n\
        if [ \"$2\" = \"stop\" ]; then exit 1; fi\nexit 0\n";
    let (_stop_guard, stop_script, _) = make_script("stop-fail", stop_fail_body);
    let err = reap_orphan_scopes(&stop_script).expect_err("stop failure must fail closed");
    match err {
        SandboxError::Io(msg) => {
            assert!(msg.contains("quanta-sbx-999999999-0.scope"), "msg: {msg}");
            assert!(msg.contains("stop exited"), "msg: {msg}");
        }
        other => panic!("expected SandboxError::Io, got {other:?}"),
    }

    let reset_fail_body = "#!/bin/sh\nif [ \"$2\" = \"list-units\" ]; then\n\
        echo \"quanta-sbx-999999998-1.scope loaded failed failed orphan\"\n\
        exit 0\nfi\n\
        if [ \"$2\" = \"reset-failed\" ]; then exit 2; fi\nexit 0\n";
    let (_reset_guard, reset_script, _) = make_script("reset-fail", reset_fail_body);
    let err = reap_orphan_scopes(&reset_script).expect_err("reset-failed failure must fail closed");
    match err {
        SandboxError::Io(msg) => {
            assert!(msg.contains("quanta-sbx-999999998-1.scope"), "msg: {msg}");
            assert!(msg.contains("reset-failed exited"), "msg: {msg}");
        }
        other => panic!("expected SandboxError::Io, got {other:?}"),
    }
}
