#!/bin/sh
# Runs the turnnet-iroh tests in a fresh network namespace that has only a
# loopback interface: no Wi-Fi, no Internet, no DNS (Decisions LAN-002).
# Needs unprivileged user namespaces (`unshare -rn`), no root.
set -eu
cd "$(dirname "$0")/.."
bin=$(cargo test -p turnnet-iroh --no-run --message-format=json 2>/dev/null |
  python3 -c 'import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["target"]["name"] == "turnnet_iroh":
        print(m["executable"])')
[ -n "$bin" ] || { echo "offline-test: could not build turnnet-iroh tests" >&2; exit 1; }
exec unshare -rn sh -c "ip link set lo up && exec '$bin' \"\$@\"" sh "$@"
