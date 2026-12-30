#!/usr/bin/env python3
"""Feasibility probe only: default-allow filter, NOT a sandbox policy."""
import ctypes
import os
import subprocess
import tempfile

bwrap = os.environ.get("BWRAP", "")
if not os.path.isabs(bwrap) or not os.access(bwrap, os.X_OK):
    raise SystemExit("Set BWRAP to an absolute trusted executable")
lib = ctypes.CDLL("libseccomp.so.2")
lib.seccomp_init.argtypes = [ctypes.c_uint32]
lib.seccomp_init.restype = ctypes.c_void_p
lib.seccomp_syscall_resolve_name.argtypes = [ctypes.c_char_p]
lib.seccomp_syscall_resolve_name.restype = ctypes.c_int
lib.seccomp_rule_add.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int, ctypes.c_uint]
lib.seccomp_export_bpf.argtypes = [ctypes.c_void_p, ctypes.c_int]
lib.seccomp_release.argtypes = [ctypes.c_void_p]
nr = lib.seccomp_syscall_resolve_name(b"getppid")
if nr < 0:
    raise SystemExit("getppid unavailable")
ctx = lib.seccomp_init(0x7fff0000)  # SCMP_ACT_ALLOW
if not ctx:
    raise SystemExit("seccomp_init failed")
def run_filter(fd, code, *extra):
    args = [bwrap, "--unshare-user", "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts", "--unshare-cgroup", "--disable-userns", "--new-session",
            "--die-with-parent", "--clearenv", "--ro-bind", "/usr", "/usr",
            "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
            "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--chdir", "/tmp",
            "--seccomp", str(fd), "--", "/usr/bin/python3", "-I", "-c", code, *extra]
    return subprocess.run(args, pass_fds=(fd,), stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=15)
program = ("import ctypes,errno,sys; "
           "lib=ctypes.CDLL(None,use_errno=True); lib.syscall.restype=ctypes.c_long; "
           "result=lib.syscall(int(sys.argv[1])); "
           "assert result == -1 and ctypes.get_errno() == errno.EPERM; print('denied')")
with tempfile.TemporaryFile() as f:
    try:
        if lib.seccomp_rule_add(ctx, 0x00050001, nr, 0) != 0:
            raise SystemExit("seccomp_rule_add failed")
        if lib.seccomp_export_bpf(ctx, f.fileno()) != 0:
            raise SystemExit("seccomp_export_bpf failed")
    finally:
        lib.seccomp_release(ctx)
    f.seek(0)
    result = run_filter(f.fileno(), program, str(nr))
    if result.returncode != 0 or result.stdout.strip() != b"denied":
        raise SystemExit(f"filter probe failed: {result.returncode} {result.stderr!r}")
with tempfile.TemporaryFile() as bad:
    bad.write(b"\x00")
    bad.flush()
    bad.seek(0)
    result = run_filter(bad.fileno(), "print('BAD_FILTER_RAN')")
    print("invalid filter diagnostic:", result.stderr.decode(errors="replace").strip())
    if result.returncode == 0 or b"BAD_FILTER_RAN" in result.stdout or b"seccomp" not in result.stderr.lower():
        raise SystemExit("invalid filter did not stop execution")
print("seccomp transport smoke passed; default-allow probe is not a policy")
