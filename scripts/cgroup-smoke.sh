#!/usr/bin/env bash
# Ephemeral cgroup-v2 feasibility probe; NOT a sandbox.
set -eu
if [ "${1:-}" != "--inside" ]; then
  [ "$#" -eq 0 ] || { echo "usage: $0" >&2; exit 2; }
  exec systemd-run --user --scope -p Delegate=yes --unit="quanta-cgroup-smoke-$$" bash "$(readlink -f "$0")" --inside
fi
cg="/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)"
case "$cg" in /sys/fs/cgroup/*/quanta-cgroup-smoke-*.scope) ;; *) echo "not in probe scope" >&2; exit 1;; esac
[ "$(findmnt -n -o FSTYPE -T "$cg")" = cgroup2 ]
[ -w "$cg" ] && [ -z "$(cat "$cg/cgroup.subtree_control")" ]
for controller in cpu memory pids; do
  grep -qw "$controller" "$cg/cgroup.controllers" || { echo "missing $controller" >&2; exit 1; }
done
sup="$cg/supervisor"
probe="$cg/probe"
cleanup() {
  rmdir "$probe" 2>/dev/null || true
  echo "-cpu -memory -pids" > "$cg/cgroup.subtree_control" 2>/dev/null || true
  echo "$$" > "$cg/cgroup.procs" 2>/dev/null || true
  rmdir "$sup" 2>/dev/null || true
}
trap cleanup EXIT
mkdir "$sup"
echo "$$" > "$sup/cgroup.procs"
echo "+cpu +memory +pids" > "$cg/cgroup.subtree_control"
mkdir "$probe"
echo "10000 100000" > "$probe/cpu.max"
echo 67108864 > "$probe/memory.max"
echo 0 > "$probe/memory.swap.max"
echo 1 > "$probe/pids.max"
printf 'limits: cpu=%s memory=%s swap=%s pids=%s\n' "$(cat "$probe/cpu.max")" "$(cat "$probe/memory.max")" "$(cat "$probe/memory.swap.max")" "$(cat "$probe/pids.max")"
before=$(grep "^max " "$probe/pids.events" | cut -d" " -f2)
timeout 20s python3 - "$probe" <<'PY'
import errno, os, sys
with open(sys.argv[1] + "/cgroup.procs", "w") as f:
    f.write(str(os.getpid()))
try:
    pid = os.fork()
except OSError as e:
    if e.errno != errno.EAGAIN:
        raise
    print("pids: fork denied with EAGAIN")
else:
    if pid == 0:
        os._exit(0)
    os.waitpid(pid, 0)
    raise SystemExit("pids limit did not deny fork")
PY
after=$(grep "^max " "$probe/pids.events" | cut -d" " -f2)
[ "$after" -gt "$before" ] || { echo "pids.events did not increment" >&2; exit 1; }
before=$(awk '$1=="nr_throttled" {print $2}' "$probe/cpu.stat")
timeout 20s python3 - "$probe" <<'PY'
import os, sys, time
with open(sys.argv[1] + "/cgroup.procs", "w") as f:
    f.write(str(os.getpid()))
end = time.monotonic() + 1
while time.monotonic() < end:
    pass
PY
after=$(awk '$1=="nr_throttled" {print $2}' "$probe/cpu.stat")
[ "$after" -gt "$before" ] || { echo "CPU throttling not observed" >&2; exit 1; }
echo "cpu: throttled count $before -> $after"
before=$(awk '$1=="oom_kill" {print $2}' "$probe/memory.events")
set +e
timeout 20s python3 - "$probe" <<'PY'
import os, sys
with open(sys.argv[1] + "/cgroup.procs", "w") as f:
    f.write(str(os.getpid()))
data = bytearray(128 * 1024 * 1024)
print(len(data))
PY
rc=$?
set -e
after=$(awk '$1=="oom_kill" {print $2}' "$probe/memory.events")
[ "$rc" -ne 0 ] && [ "$after" -gt "$before" ] || { echo "memory OOM kill not observed" >&2; exit 1; }
echo "memory: probe command exit $rc, oom_kill $before -> $after"
echo "cgroup feasibility smoke passed; this is not sandbox validation"
