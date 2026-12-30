#!/usr/bin/env bash
# Opt-in feasibility smoke only. Not an isolation backend.
set -euo pipefail
: "${BWRAP:?Set BWRAP to the absolute path of a trusted bubblewrap executable}"
[[ "$BWRAP" = /* && -x "$BWRAP" ]] || { echo "BWRAP must be absolute and executable" >&2; exit 1; }
marker="$(mktemp /tmp/quanta-bwrap-smoke.XXXXXXXX)"
trap 'rm -f -- "$marker"' EXIT
host_ns=()
for ns in user mnt pid net ipc uts cgroup; do
  host_ns+=("$(readlink "/proc/self/ns/$ns")")
done
timeout 15s "$BWRAP" --unshare-user --unshare-pid --unshare-net --unshare-ipc \
  --unshare-uts --unshare-cgroup --disable-userns --new-session --die-with-parent \
  --clearenv --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
  --proc /proc --dev /dev --tmpfs /tmp --chdir /tmp -- \
  /usr/bin/python3 -I - "$marker" "${host_ns[@]}" <<'PY'
import os, socket, subprocess, sys
names = ("user", "mnt", "pid", "net", "ipc", "uts", "cgroup")
assert len(sys.argv) == 9
for name, host in zip(names, sys.argv[2:]):
    assert os.readlink("/proc/self/ns/" + name) != host, name
assert not os.path.exists(sys.argv[1]), "host marker is visible"
assert "HOME" not in os.environ, "host environment leaked"
assert os.statvfs("/usr").f_flag & os.ST_RDONLY, "/usr is not read-only"
with open("/tmp/probe", "w", encoding="utf-8") as f:
    f.write("ok")
os.unlink("/tmp/probe")
assert {name for _, name in socket.if_nameindex()} == {"lo"}
caps = next(line for line in open("/proc/self/status") if line.startswith("CapEff:"))
assert int(caps.split()[1], 16) == 0, caps
result = subprocess.run(["/usr/bin/unshare", "--user", "--map-root-user", "/usr/bin/true"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, check=False)
assert result.returncode != 0, "nested user namespace was allowed"
print("namespace/mount/environment smoke passed")
PY
echo "Bubblewrap smoke passed (not a security proof)"
