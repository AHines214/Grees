//! Experimental, opt-in Linux Bubblewrap launcher for fixed trusted probes.
//!
//! Combines namespace isolation, optional pure-Rust default-deny seccomp BPF
//! filtering, optional pre-exec delegated cgroup v2 limits via
//! `systemd-run --user --scope`, cleared environments, wall-clock timeouts,
//! and bounded stdout/stderr readers.
//!
//! This is NOT a complete production sandbox, NOT wired into `execute()`, and
//! must NOT be used to run untrusted model-generated code or commands. See
//! `docs/SANDBOX-THREAT-MODEL.md` for remaining security review and validation
//! gates.
use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::os::unix::io::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;

pub const MAX_ARGS: usize = 64;
pub const MAX_ARG_BYTES: usize = 4096;
pub const MAX_ENV_VARS: usize = 32;
pub const MAX_ENV_KEY_BYTES: usize = 64;
pub const MAX_ENV_VALUE_BYTES: usize = 1024;
pub const MAX_MOUNTS: usize = 16;
pub const MAX_SYMLINKS: usize = 8;
pub const MAX_TIMEOUT_MS: u64 = 60_000;
pub const MAX_STDIN_BYTES: usize = 16 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
pub const MAX_TMPFS_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_TMPFS_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SECCOMP_SYSCALLS: usize = 200;
pub const MIN_MEMORY_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_MEMORY_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const MIN_TASKS_MAX: u32 = 2;
pub const MAX_TASKS_MAX: u32 = 256;

// Linux classic BPF constants for seccomp_data on x86_64.
const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_RET_K: u16 = 0x06;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ERRNO_EPERM: u32 = 0x0005_0001;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_DATA_NR_OFFSET: u32 = 0;
const SECCOMP_DATA_ARCH_OFFSET: u32 = 4;

// Default-deny x86_64 syscall allowlist for single-process compute probes.
// Excludes networking (socket/connect/bind/...), spawning (fork/vfork/clone/clone3),
// namespaces/mounts (unshare/setns/mount/...), ptrace, bpf, io_uring, and keyrings.
// `execve` is required because Bubblewrap installs seccomp before exec'ing the target.
#[cfg(any(target_arch = "x86_64", test))]
const X86_64_COMPUTE_ALLOWLIST: &[u32] = &[
    0,   // read
    1,   // write
    3,   // close
    4,   // stat
    5,   // fstat
    6,   // lstat
    7,   // poll
    8,   // lseek
    9,   // mmap
    10,  // mprotect
    11,  // munmap
    12,  // brk
    13,  // rt_sigaction
    14,  // rt_sigprocmask
    15,  // rt_sigreturn
    16,  // ioctl
    17,  // pread64
    18,  // pwrite64
    19,  // readv
    20,  // writev
    21,  // access
    22,  // pipe
    23,  // select
    24,  // sched_yield
    25,  // mremap
    26,  // msync
    28,  // madvise
    32,  // dup
    33,  // dup2
    39,  // getpid
    59,  // execve
    60,  // exit
    61,  // wait4
    63,  // uname
    72,  // fcntl
    73,  // flock
    74,  // fsync
    75,  // fdatasync
    76,  // truncate
    77,  // ftruncate
    79,  // getcwd
    87,  // unlink
    89,  // readlink
    95,  // umask
    97,  // getrlimit
    98,  // getrusage
    99,  // sysinfo
    100, // times
    102, // getuid
    104, // getgid
    107, // geteuid
    108, // getegid
    110, // getppid
    111, // getpgrp
    115, // getgroups
    131, // sigaltstack
    137, // statfs
    138, // fstatfs
    157, // prctl
    158, // arch_prctl
    186, // gettid
    202, // futex
    204, // sched_getaffinity
    217, // getdents64
    218, // set_tid_address
    221, // fadvise64
    228, // clock_gettime
    229, // clock_getres
    230, // clock_nanosleep
    231, // exit_group
    232, // epoll_wait
    233, // epoll_ctl
    257, // openat
    258, // mkdirat
    262, // newfstatat
    263, // unlinkat
    264, // renameat
    267, // readlinkat
    269, // faccessat
    273, // set_robust_list
    281, // epoll_pwait
    290, // eventfd2
    291, // epoll_create1
    292, // dup3
    293, // pipe2
    295, // preadv
    296, // pwritev
    302, // prlimit64
    316, // renameat2
    318, // getrandom
    332, // statx
    334, // rseq
    439, // faccessat2
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOnlyBind {
    pub source: PathBuf,
    pub target: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymlinkSpec {
    pub target: String,
    pub link_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeccompPolicy {
    Disabled,
    /// Strict default-deny (`EPERM`) x86_64 allowlist without networking,
    /// spawning (`fork`/`vfork`/`clone`/`clone3`), namespaces, mounts, or ptrace.
    ComputeNoNetNoSpawn,
    /// Caller-supplied sorted/deduplicated syscall allowlist (`EPERM` default).
    CustomAllowlist(Vec<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CgroupLimits {
    pub systemd_run_path: PathBuf,
    pub memory_max_bytes: u64,
    pub cpu_quota_percent: u32,
    pub tasks_max: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub bwrap_path: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub ro_binds: Vec<ReadOnlyBind>,
    pub symlinks: Vec<SymlinkSpec>,
    pub env: Vec<(String, String)>,
    pub tmpfs_bytes: usize,
    pub timeout_ms: u64,
    pub max_stdout_bytes: usize,
    pub max_stderr_bytes: usize,
    pub stdin_bytes: Option<Vec<u8>>,
    pub seccomp: SeccompPolicy,
    pub cgroup: Option<CgroupLimits>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxError {
    UnsupportedPlatform,
    InvalidPolicy(&'static str),
    LaunchFailed(String),
    Io(String),
    Timeout,
    OutputLimitExceeded { stream: OutputStream },
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SandboxError::UnsupportedPlatform => write!(f, "sandbox requires Linux x86_64"),
            SandboxError::InvalidPolicy(msg) => write!(f, "invalid sandbox policy: {msg}"),
            SandboxError::LaunchFailed(msg) => write!(f, "sandbox launch failed: {msg}"),
            SandboxError::Io(msg) => write!(f, "sandbox I/O error: {msg}"),
            SandboxError::Timeout => write!(f, "sandbox process exceeded timeout"),
            SandboxError::OutputLimitExceeded { stream } => {
                write!(f, "sandbox {stream:?} exceeded byte limit")
            }
        }
    }
}

impl std::error::Error for SandboxError {}

fn bpf_insn(code: u16, jt: u8, jf: u8, k: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&code.to_ne_bytes());
    out[2] = jt;
    out[3] = jf;
    out[4..8].copy_from_slice(&k.to_ne_bytes());
    out
}

/// Encodes a validated default-deny classic BPF seccomp program for x86_64.
/// Returns `Ok(None)` only when `SeccompPolicy::Disabled`.
pub fn build_seccomp_bpf(policy: &SeccompPolicy) -> Result<Option<Vec<u8>>, SandboxError> {
    let allowlist: Vec<u32> = match policy {
        SeccompPolicy::Disabled => return Ok(None),
        SeccompPolicy::ComputeNoNetNoSpawn => {
            #[cfg(not(target_arch = "x86_64"))]
            {
                return Err(SandboxError::UnsupportedPlatform);
            }
            #[cfg(target_arch = "x86_64")]
            {
                X86_64_COMPUTE_ALLOWLIST.to_vec()
            }
        }
        SeccompPolicy::CustomAllowlist(raw) => {
            if raw.is_empty() {
                return Err(SandboxError::InvalidPolicy("seccomp allowlist must not be empty"));
            }
            let set: BTreeSet<u32> = raw.iter().copied().collect();
            if set.len() > MAX_SECCOMP_SYSCALLS {
                return Err(SandboxError::InvalidPolicy("seccomp allowlist too large"));
            }
            set.into_iter().collect()
        }
    };

    if allowlist.len() > MAX_SECCOMP_SYSCALLS {
        return Err(SandboxError::InvalidPolicy("seccomp allowlist too large"));
    }

    let n = allowlist.len();
    let mut bytes = Vec::with_capacity((n + 6) * 8);
    // Load arch and kill process immediately on architecture mismatch.
    bytes.extend_from_slice(&bpf_insn(BPF_LD_W_ABS, 0, 0, SECCOMP_DATA_ARCH_OFFSET));
    bytes.extend_from_slice(&bpf_insn(BPF_JMP_JEQ_K, 1, 0, AUDIT_ARCH_X86_64));
    bytes.extend_from_slice(&bpf_insn(BPF_RET_K, 0, 0, SECCOMP_RET_KILL_PROCESS));
    // Load syscall number and compare against each allowlisted entry.
    bytes.extend_from_slice(&bpf_insn(BPF_LD_W_ABS, 0, 0, SECCOMP_DATA_NR_OFFSET));
    for (idx, nr) in allowlist.iter().enumerate() {
        let jump_to_allow = (n - idx) as u8;
        bytes.extend_from_slice(&bpf_insn(BPF_JMP_JEQ_K, jump_to_allow, 0, *nr));
    }
    // Default deny with EPERM; final instruction returns ALLOW.
    bytes.extend_from_slice(&bpf_insn(BPF_RET_K, 0, 0, SECCOMP_RET_ERRNO_EPERM));
    bytes.extend_from_slice(&bpf_insn(BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW));
    debug_assert_eq!(bytes.len() % 8, 0);
    Ok(Some(bytes))
}

fn check_clean_str(
    s: &str,
    max_bytes: usize,
    empty_err: &'static str,
    len_err: &'static str,
    nul_err: &'static str,
) -> Result<(), SandboxError> {
    if s.is_empty() {
        return Err(SandboxError::InvalidPolicy(empty_err));
    }
    if s.len() > max_bytes {
        return Err(SandboxError::InvalidPolicy(len_err));
    }
    if s.as_bytes().contains(&0) {
        return Err(SandboxError::InvalidPolicy(nul_err));
    }
    Ok(())
}

fn path_to_abs_str<'a>(path: &'a Path, label: &'static str) -> Result<&'a str, SandboxError> {
    if !path.is_absolute() {
        return Err(SandboxError::InvalidPolicy(label));
    }
    let s = path
        .to_str()
        .ok_or(SandboxError::InvalidPolicy("non-UTF-8 path"))?;
    check_clean_str(s, MAX_ARG_BYTES, "empty path", "path too long", "NUL byte in path")?;
    Ok(s)
}

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn valid_unit_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name.ends_with(".scope")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

/// Validates delegated cgroup v2 limits and builds `systemd-run --user --scope` args.
pub fn build_systemd_scope_args(
    unit_name: &str,
    limits: &CgroupLimits,
) -> Result<Vec<String>, SandboxError> {
    let _ = path_to_abs_str(&limits.systemd_run_path, "systemd_run_path must be absolute")?;
    if !valid_unit_name(unit_name) {
        return Err(SandboxError::InvalidPolicy("invalid systemd scope unit name"));
    }
    if limits.memory_max_bytes < MIN_MEMORY_MAX_BYTES
        || limits.memory_max_bytes > MAX_MEMORY_MAX_BYTES
    {
        return Err(SandboxError::InvalidPolicy("memory_max_bytes out of bounds"));
    }
    if limits.cpu_quota_percent == 0 || limits.cpu_quota_percent > 100 {
        return Err(SandboxError::InvalidPolicy("cpu_quota_percent out of bounds"));
    }
    if limits.tasks_max < MIN_TASKS_MAX || limits.tasks_max > MAX_TASKS_MAX {
        return Err(SandboxError::InvalidPolicy("tasks_max out of bounds"));
    }

    Ok(vec![
        "--user".into(),
        "--scope".into(),
        "--quiet".into(),
        format!("--unit={unit_name}"),
        "-p".into(),
        format!("MemoryMax={}", limits.memory_max_bytes),
        "-p".into(),
        "MemorySwapMax=0".into(),
        "-p".into(),
        format!("CPUQuota={}%", limits.cpu_quota_percent),
        "-p".into(),
        format!("TasksMax={}", limits.tasks_max),
        "--".into(),
    ])
}

/// Validates policy and builds exact Bubblewrap CLI arguments without spawning.
/// When `seccomp_fd` is `Some(fd)`, adds `--seccomp <fd>` so Bubblewrap loads the
/// BPF program before executing the sandboxed target.
pub fn build_bwrap_args_with_seccomp_fd(
    policy: &SandboxPolicy,
    seccomp_fd: Option<i32>,
) -> Result<Vec<String>, SandboxError> {
    let _ = path_to_abs_str(&policy.bwrap_path, "bwrap_path must be absolute")?;
    let program = path_to_abs_str(&policy.program, "program must be absolute")?;

    if policy.args.len() > MAX_ARGS {
        return Err(SandboxError::InvalidPolicy("too many arguments"));
    }
    if policy.ro_binds.len() > MAX_MOUNTS {
        return Err(SandboxError::InvalidPolicy("too many read-only binds"));
    }
    if policy.symlinks.len() > MAX_SYMLINKS {
        return Err(SandboxError::InvalidPolicy("too many symlinks"));
    }
    if policy.env.len() > MAX_ENV_VARS {
        return Err(SandboxError::InvalidPolicy("too many environment variables"));
    }
    if policy.timeout_ms == 0 || policy.timeout_ms > MAX_TIMEOUT_MS {
        return Err(SandboxError::InvalidPolicy("timeout_ms out of bounds"));
    }
    if policy.tmpfs_bytes == 0 || policy.tmpfs_bytes > MAX_TMPFS_BYTES {
        return Err(SandboxError::InvalidPolicy("tmpfs_bytes out of bounds"));
    }
    if policy.max_stdout_bytes > MAX_OUTPUT_BYTES {
        return Err(SandboxError::InvalidPolicy("max_stdout_bytes out of bounds"));
    }
    if policy.max_stderr_bytes > MAX_OUTPUT_BYTES {
        return Err(SandboxError::InvalidPolicy("max_stderr_bytes out of bounds"));
    }
    if let Some(ref data) = policy.stdin_bytes {
        if data.len() > MAX_STDIN_BYTES {
            return Err(SandboxError::InvalidPolicy("stdin_bytes out of bounds"));
        }
    }

    if let Some(fd) = seccomp_fd {
        if fd < 3 {
            return Err(SandboxError::InvalidPolicy("seccomp fd must be >= 3"));
        }
    }
    if !matches!(policy.seccomp, SeccompPolicy::Disabled) && seccomp_fd.is_none() {
        return Err(SandboxError::InvalidPolicy("seccomp policy requires seccomp fd"));
    }
    if matches!(policy.seccomp, SeccompPolicy::Disabled) && seccomp_fd.is_some() {
        return Err(SandboxError::InvalidPolicy("unexpected seccomp fd when disabled"));
    }

    let mut argv = vec![
        "--unshare-user".into(),
        "--unshare-pid".into(),
        "--unshare-net".into(),
        "--unshare-ipc".into(),
        "--unshare-uts".into(),
        "--unshare-cgroup".into(),
        "--disable-userns".into(),
        "--assert-userns-disabled".into(),
        "--new-session".into(),
        "--die-with-parent".into(),
        "--clearenv".into(),
    ];

    for bind in &policy.ro_binds {
        let src = path_to_abs_str(&bind.source, "ro_bind source must be absolute")?;
        let dst = path_to_abs_str(&bind.target, "ro_bind target must be absolute")?;
        argv.push("--ro-bind".into());
        argv.push(src.into());
        argv.push(dst.into());
    }

    for link in &policy.symlinks {
        check_clean_str(
            &link.target,
            MAX_ARG_BYTES,
            "empty symlink target",
            "symlink target too long",
            "NUL byte in symlink target",
        )?;
        let dst = path_to_abs_str(&link.link_path, "symlink path must be absolute")?;
        argv.push("--symlink".into());
        argv.push(link.target.clone());
        argv.push(dst.into());
    }

    argv.push("--proc".into());
    argv.push("/proc".into());
    argv.push("--dev".into());
    argv.push("/dev".into());
    argv.push("--size".into());
    argv.push(policy.tmpfs_bytes.to_string());
    argv.push("--tmpfs".into());
    argv.push("/tmp".into());
    argv.push("--chdir".into());
    argv.push("/tmp".into());

    let mut seen_keys = BTreeSet::new();
    for (key, value) in &policy.env {
        check_clean_str(
            key,
            MAX_ENV_KEY_BYTES,
            "empty env key",
            "env key too long",
            "NUL byte in env key",
        )?;
        if !valid_env_key(key) {
            return Err(SandboxError::InvalidPolicy("invalid env key characters"));
        }
        if !seen_keys.insert(key.as_str()) {
            return Err(SandboxError::InvalidPolicy("duplicate env key"));
        }
        if value.len() > MAX_ENV_VALUE_BYTES {
            return Err(SandboxError::InvalidPolicy("env value too long"));
        }
        if value.as_bytes().contains(&0) {
            return Err(SandboxError::InvalidPolicy("NUL byte in env value"));
        }
        argv.push("--setenv".into());
        argv.push(key.clone());
        argv.push(value.clone());
    }

    if let Some(fd) = seccomp_fd {
        argv.push("--seccomp".into());
        argv.push(fd.to_string());
    }

    argv.push("--".into());
    argv.push(program.into());
    for arg in &policy.args {
        if arg.len() > MAX_ARG_BYTES {
            return Err(SandboxError::InvalidPolicy("argument too long"));
        }
        if arg.as_bytes().contains(&0) {
            return Err(SandboxError::InvalidPolicy("NUL byte in argument"));
        }
        argv.push(arg.clone());
    }

    Ok(argv)
}

/// Convenience wrapper for policies with `SeccompPolicy::Disabled`.
pub fn build_bwrap_args(policy: &SandboxPolicy) -> Result<Vec<String>, SandboxError> {
    build_bwrap_args_with_seccomp_fd(policy, None)
}

#[cfg(target_os = "linux")]
fn write_anonymous_bpf(bytes: &[u8]) -> Result<File, SandboxError> {
    for _ in 0..8 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/quanta-seccomp-{}-{seq}.bpf", std::process::id()));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                // Unlink immediately so no BPF file remains on disk even on crash.
                let _ = fs::remove_file(&path);
                file.write_all(bytes)
                    .map_err(|e| SandboxError::Io(format!("write seccomp bpf: {e}")))?;
                file.seek(SeekFrom::Start(0))
                    .map_err(|e| SandboxError::Io(format!("seek seccomp bpf: {e}")))?;
                return Ok(file);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(SandboxError::Io(format!("create seccomp bpf: {e}"))),
        }
    }
    Err(SandboxError::Io("could not allocate unique seccomp temp file".into()))
}

#[cfg(target_os = "linux")]
extern "C" {
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
}

#[cfg(target_os = "linux")]
const F_SETFD: i32 = 2;

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
    overflow: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<(Vec<u8>, bool), String>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => return Ok((buf, false)),
                Ok(n) => {
                    let remaining = limit.saturating_sub(buf.len());
                    if n > remaining {
                        buf.extend_from_slice(&chunk[..remaining]);
                        overflow.store(true, Ordering::SeqCst);
                        return Ok((buf, true));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    })
}

fn reset_failed_scope(stop_scope: Option<(&Path, &str)>) {
    if let Some((systemctl, unit)) = stop_scope {
        let _ = Command::new(systemctl)
            .args(["--user", "reset-failed", unit])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn kill_and_wait(child: &mut Child, stop_scope: Option<(&Path, &str)>) {
    let _ = child.kill();
    if let Some((systemctl, unit)) = stop_scope {
        let _ = Command::new(systemctl)
            .args(["--user", "stop", unit])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.wait();
    reset_failed_scope(stop_scope);
}

fn verify_regular_file(path: &Path, label: &str) -> Result<(), SandboxError> {
    let meta = fs::metadata(path)
        .map_err(|e| SandboxError::LaunchFailed(format!("{label} unavailable: {e}")))?;
    if !meta.is_file() {
        return Err(SandboxError::LaunchFailed(format!(
            "{label} is not a regular file"
        )));
    }
    Ok(())
}

/// Executes a fixed trusted probe under Bubblewrap with optional pure-Rust
/// default-deny seccomp BPF and optional pre-exec delegated cgroup v2 scope.
///
/// Fails closed if the platform is unsupported, if the policy is invalid, or if
/// Bubblewrap, seccomp, or `systemd-run` cannot be launched; never falls back
/// to direct or unrestricted execution.
#[cfg(target_os = "linux")]
pub fn run_bwrap(policy: &SandboxPolicy) -> Result<SandboxOutput, SandboxError> {
    let bpf_bytes = build_seccomp_bpf(&policy.seccomp)?;
    let bpf_file = match bpf_bytes {
        Some(bytes) => Some(write_anonymous_bpf(&bytes)?),
        None => None,
    };
    let seccomp_fd = bpf_file.as_ref().map(|f| f.as_raw_fd());
    let bwrap_argv = build_bwrap_args_with_seccomp_fd(policy, seccomp_fd)?;
    verify_regular_file(&policy.bwrap_path, "bwrap")?;

    let mut scope_unit: Option<String> = None;
    let mut systemctl_path: Option<PathBuf> = None;
    let mut cmd = if let Some(ref cg) = policy.cgroup {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let unit = format!("quanta-sbx-{}-{seq}.scope", std::process::id());
        let scope_argv = build_systemd_scope_args(&unit, cg)?;
        verify_regular_file(&cg.systemd_run_path, "systemd-run")?;
        if let Some(dir) = cg.systemd_run_path.parent() {
            let candidate = dir.join("systemctl");
            if candidate.is_file() {
                systemctl_path = Some(candidate);
            }
        }
        let mut c = Command::new(&cg.systemd_run_path);
        c.args(&scope_argv);
        c.arg(&policy.bwrap_path);
        c.args(&bwrap_argv);
        // Pass only the minimal environment required to talk to systemd --user.
        // Bubblewrap still runs with --clearenv so the worker sees none of this.
        c.env_clear();
        if let Some(v) = std::env::var_os("XDG_RUNTIME_DIR") {
            c.env("XDG_RUNTIME_DIR", v);
        }
        if let Some(v) = std::env::var_os("DBUS_SESSION_BUS_ADDRESS") {
            c.env("DBUS_SESSION_BUS_ADDRESS", v);
        }
        scope_unit = Some(unit);
        c
    } else {
        let mut c = Command::new(&policy.bwrap_path);
        c.args(&bwrap_argv);
        c.env_clear();
        c
    };

    if policy.stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(fd) = seccomp_fd {
        // SAFETY: Runs in the forked child immediately before exec; clears
        // FD_CLOEXEC solely on the dedicated anonymous read-only BPF descriptor
        // passed to `bwrap --seccomp <fd>`.
        unsafe {
            cmd.pre_exec(move || {
                if fcntl(fd, F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| SandboxError::LaunchFailed(e.to_string()))?;
    // Parent no longer needs the BPF descriptor after spawn.
    drop(bpf_file);

    let stop_scope = match (&systemctl_path, &scope_unit) {
        (Some(p), Some(u)) => Some((p.as_path(), u.as_str())),
        _ => None,
    };

    let stdin_handle = if let Some(data) = policy.stdin_bytes.clone() {
        match child.stdin.take() {
            Some(mut pipe) => Some(thread::spawn(move || {
                // Best-effort write: child may exit early or ignore stdin.
                let _ = pipe.write_all(&data);
                let _ = pipe.flush();
                drop(pipe);
            })),
            None => {
                kill_and_wait(&mut child, stop_scope);
                return Err(SandboxError::Io("failed to capture stdin".into()));
            }
        }
    } else {
        None
    };

    let stdout_pipe = match child.stdout.take() {
        Some(p) => p,
        None => {
            kill_and_wait(&mut child, stop_scope);
            return Err(SandboxError::Io("failed to capture stdout".into()));
        }
    };
    let stderr_pipe = match child.stderr.take() {
        Some(p) => p,
        None => {
            kill_and_wait(&mut child, stop_scope);
            return Err(SandboxError::Io("failed to capture stderr".into()));
        }
    };

    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stderr_overflow = Arc::new(AtomicBool::new(false));
    let stdout_handle =
        spawn_bounded_reader(stdout_pipe, policy.max_stdout_bytes, Arc::clone(&stdout_overflow));
    let stderr_handle =
        spawn_bounded_reader(stderr_pipe, policy.max_stderr_bytes, Arc::clone(&stderr_overflow));

    let deadline = Instant::now() + Duration::from_millis(policy.timeout_ms);
    let mut timed_out = false;
    let mut exit_code = None;

    loop {
        if stdout_overflow.load(Ordering::SeqCst) || stderr_overflow.load(Ordering::SeqCst) {
            kill_and_wait(&mut child, stop_scope);
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_and_wait(&mut child, stop_scope);
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                kill_and_wait(&mut child, stop_scope);
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(SandboxError::Io(e.to_string()));
            }
        }
    }

    let stdout_res = stdout_handle
        .join()
        .map_err(|_| SandboxError::Io("stdout reader panicked".into()))?
        .map_err(SandboxError::Io)?;
    let stderr_res = stderr_handle
        .join()
        .map_err(|_| SandboxError::Io("stderr reader panicked".into()))?
        .map_err(SandboxError::Io)?;

    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    if exit_code != Some(0) && !timed_out {
        reset_failed_scope(stop_scope);
    }

    if stdout_res.1 {
        return Err(SandboxError::OutputLimitExceeded {
            stream: OutputStream::Stdout,
        });
    }
    if stderr_res.1 {
        return Err(SandboxError::OutputLimitExceeded {
            stream: OutputStream::Stderr,
        });
    }
    if timed_out {
        return Err(SandboxError::Timeout);
    }

    Ok(SandboxOutput {
        exit_code,
        stdout: stdout_res.0,
        stderr: stderr_res.0,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn run_bwrap(_policy: &SandboxPolicy) -> Result<SandboxOutput, SandboxError> {
    Err(SandboxError::UnsupportedPlatform)
}

/// Strictly parses an Quanta-managed systemd scope unit name of the form
/// `quanta-sbx-<pid>-<seq>.scope`, returning `Some(pid)` only for valid,
/// canonical non-zero `u32` PIDs and valid `u64` sequence numbers.
pub fn parse_quanta_scope_pid(unit_name: &str) -> Option<u32> {
    if unit_name.len() > 96 {
        return None;
    }
    let inner = unit_name.strip_prefix("quanta-sbx-")?.strip_suffix(".scope")?;
    let (pid_str, seq_str) = inner.split_once('-')?;
    if pid_str.is_empty()
        || seq_str.is_empty()
        || pid_str.starts_with('0')
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !seq_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let pid = pid_str.parse::<u32>().ok()?;
    if pid == 0 {
        return None;
    }
    let _seq = seq_str.parse::<u64>().ok()?;
    Some(pid)
}

#[cfg(target_os = "linux")]
fn minimal_systemd_cmd(systemctl_path: &Path) -> Command {
    let mut c = Command::new(systemctl_path);
    c.env_clear();
    if let Some(v) = std::env::var_os("XDG_RUNTIME_DIR") {
        c.env("XDG_RUNTIME_DIR", v);
    }
    if let Some(v) = std::env::var_os("DBUS_SESSION_BUS_ADDRESS") {
        c.env("DBUS_SESSION_BUS_ADDRESS", v);
    }
    c.stdin(Stdio::null());
    c
}

/// Lists `quanta-sbx-*.scope` units under the user systemd manager and stops /
/// resets-failed any unit whose unit name strictly matches
/// `quanta-sbx-<pid>-<seq>.scope` and whose owning `/proc/<pid>` no longer
/// exists. Never touches units belonging to live PIDs or non-matching names.
///
/// Fails closed with `SandboxError::Io` if `stop` or `reset-failed` fails to
/// spawn or exits non-zero; a unit is only appended to the returned list after
/// both applicable commands succeed.
#[cfg(target_os = "linux")]
pub fn reap_orphan_scopes(systemctl_path: &Path) -> Result<Vec<String>, SandboxError> {
    let _ = path_to_abs_str(systemctl_path, "systemctl_path must be absolute")?;
    verify_regular_file(systemctl_path, "systemctl")?;
    if !Path::new("/proc").is_dir() {
        return Err(SandboxError::LaunchFailed("/proc unavailable".into()));
    }

    let output = minimal_systemd_cmd(systemctl_path)
        .args([
            "--user",
            "list-units",
            "quanta-sbx-*.scope",
            "--all",
            "--no-legend",
            "--plain",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| SandboxError::LaunchFailed(format!("systemctl list-units failed: {e}")))?;

    if !output.status.success() {
        return Err(SandboxError::LaunchFailed(format!(
            "systemctl list-units exited with {:?}",
            output.status.code()
        )));
    }

    let listing = String::from_utf8_lossy(&output.stdout);
    let mut reaped = Vec::new();
    for line in listing.lines() {
        let mut cols = line.split_whitespace();
        let unit = match cols.next() {
            Some(u) => u,
            None => continue,
        };
        let pid = match parse_quanta_scope_pid(unit) {
            Some(p) => p,
            None => continue,
        };
        if Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        let _load = cols.next();
        let active = cols.next();
        if !matches!(active, Some("inactive") | Some("failed")) {
            let stop_status = minimal_systemd_cmd(systemctl_path)
                .args(["--user", "stop", unit])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| {
                    SandboxError::Io(format!("failed to reap {unit}: stop spawn: {e}"))
                })?;
            if !stop_status.success() {
                return Err(SandboxError::Io(format!(
                    "failed to reap {unit}: stop exited with {:?}",
                    stop_status.code()
                )));
            }
        }
        let reset_status = minimal_systemd_cmd(systemctl_path)
            .args(["--user", "reset-failed", unit])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| {
                SandboxError::Io(format!("failed to reap {unit}: reset-failed spawn: {e}"))
            })?;
        if !reset_status.success() {
            return Err(SandboxError::Io(format!(
                "failed to reap {unit}: reset-failed exited with {:?}",
                reset_status.code()
            )));
        }
        reaped.push(unit.to_string());
    }
    Ok(reaped)
}

#[cfg(not(target_os = "linux"))]
pub fn reap_orphan_scopes(_systemctl_path: &Path) -> Result<Vec<String>, SandboxError> {
    Err(SandboxError::UnsupportedPlatform)
}
