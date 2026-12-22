#!/usr/bin/env bash
# M25 Nearby spike (plan §6, P-8): before trusting the full mesh over Nearby,
# measure on the attached phones how many Nearby P2P_CLUSTER connections a
# phone holds at once, whether BYTES payloads arrive in order, and the BYTES
# size limit. Raw Nearby, no TurnNet. Every phone connects to every other.
#
#   platform/android/device-tests/nearby-spike.sh        # 60 s
#   SECS=120 platform/android/device-tests/nearby-spike.sh
#
# Report the SPIKE_DONE line of every phone. A phone whose "max" stays below
# (phones - 1) cannot hold the full mesh: send the numbers to the owner
# before same-room games of that size are trusted (plan §2, §6).
source "$(dirname "$0")/lib.sh"
SECS=${SECS:-60}
mapfile -t phones < <(tn_devices)
(( ${#phones[@]} >= 2 )) || { echo "needs at least 2 phones"; exit 2; }
[ "${TN_SKIP_BUILD:-0}" = 1 ] || tn_build || exit 2
for p in "${phones[@]}"; do tn_install "$p" || exit 2; done
for p in "${phones[@]}"; do tn_app_start "$p" spike --ei tn_spike_secs "$SECS"; done
sleep $((SECS + 10))
for p in "${phones[@]}"; do
  say "$p $("$ADB" -s "$p" shell getprop ro.product.model | tr -d '\r') Android $("$ADB" -s "$p" shell getprop ro.build.version.release | tr -d '\r')"
  tn_app_log "$p" | grep '^SPIKE_START\|^SPIKE_DONE\|^SPIKE_FAILED' | sed 's/^/    /'
  setup=$(tn_app_log "$p" | grep '^SPIKE_CONNECTED' | sed 's/.*setup_ms=//' | sort -n | tr '\n' ' ')
  say "    connection setup times (ms): $setup"
done
