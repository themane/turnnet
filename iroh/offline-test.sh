#!/bin/sh
# Runs every turnnet-iroh test binary (unit tests and the in-process session
# tests) in a fresh network namespace that has only a loopback interface: no
# Wi-Fi, no Internet, no DNS (Decisions LAN-002). Needs unprivileged user
# namespaces (`unshare -rn`), no root. Extra arguments go to each binary.
set -eu
cd "$(dirname "$0")/.."
bins=$(cargo test -p turnnet-iroh --no-run --message-format=json 2>/dev/null |
  python3 -c 'import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["package_id"].find("turnnet-iroh") >= 0:
        print(m["executable"])')
[ -n "$bins" ] || { echo "offline-test: could not build turnnet-iroh tests" >&2; exit 1; }
for bin in $bins; do
  unshare -rn sh -c "ip link set lo up && exec '$bin' \"\$@\"" sh "$@"
done
