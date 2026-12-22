#!/usr/bin/env bash
# M23 (Spec §61): idle data, battery, CPU and memory of the sample app on
# the first phone, in an N-player game held idle for SECS (no moves after
# the start), with desktop peers filling the game. Prints the numbers.
#
#   N=8 SECS=600 platform/android/device-tests/measure.sh
source "$(dirname "$0")/lib.sh"
N=${N:-8}
SECS=${SECS:-300}
mapfile -t phones < <(tn_devices)
PHONE=${phones[0]:?no device attached}
[ "${TN_SKIP_BUILD:-0}" = 1 ] || tn_build || exit 2
tn_install "$PHONE" || exit 2
uid=$("$ADB" -s "$PHONE" shell dumpsys package "$PKG" | sed -n 's/.*userId=\([0-9]*\).*/\1/p' | head -1)
"$ADB" -s "$PHONE" shell dumpsys batterystats --reset >/dev/null
"$ADB" -s "$PHONE" shell dumpsys battery unplug
rx0=$("$ADB" -s "$PHONE" shell cat /proc/net/xt_qtaguid/stats 2>/dev/null | awk -v u="$uid" '$4==u {r+=$6; t+=$8} END {print r+0, t+0}')
# One move only, then a long idle game: --moves 1000 and a long think time.
tn_app_start "$PHONE" host --ei tn_players "$N" --el tn_moves 1000 --el tn_move_delay $((SECS * 1000)) --el tn_timeout $(((SECS + 120) * 1000))
inv=$(tn_app_wait "$PHONE" 60 INVITE); inv=${inv#INVITE }
for ((i = 1; i < N; i++)); do tn_peer_start "$i" join --invite "$inv" --moves 1000 --move-delay $((SECS * 1000)) --timeout $((SECS + 120)); done
tn_app_wait "$PHONE" 120 READY >/dev/null && say "ready; idle for ${SECS}s"
t0=$(date +%s); sleep "$SECS"
say "cpu: $("$ADB" -s "$PHONE" shell top -b -n 1 | grep "$PKG" | head -1)"
say "memory: $("$ADB" -s "$PHONE" shell dumpsys meminfo "$PKG" | grep -E 'TOTAL PSS|TOTAL:' | head -1)"
say "data (uid $uid): $("$ADB" -s "$PHONE" shell dumpsys netstats detail 2>/dev/null | grep -A3 "uid=$uid" | grep -E 'rb=|tb=' | head -3 | tr -s ' ')"
"$ADB" -s "$PHONE" shell dumpsys batterystats --charged "$PKG" > "$TN_OUT/batterystats.txt"
say "battery: $(grep -E 'Estimated power use|Uid u0a' "$TN_OUT/batterystats.txt" | head -3 | tr -s ' ')"
say "elapsed $(( $(date +%s) - t0 ))s; full batterystats in $TN_OUT/batterystats.txt"
"$ADB" -s "$PHONE" shell dumpsys battery reset
tn_app_kill "$PHONE"; tn_peers_stop
