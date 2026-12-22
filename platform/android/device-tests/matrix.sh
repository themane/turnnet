#!/usr/bin/env bash
# M23 (Spec §58): LOCAL_LAN and INTERNET games at 2, 4 and 8 players with
# the attached phones, filled up to the count with desktop turnnet-peer
# processes on this machine. Each count runs twice: a phone hosts, then a
# desktop peer hosts. Every player must end on the same commit hash.
#
#   platform/android/device-tests/matrix.sh lan            # phones + this machine on one Wi-Fi
#   TN_RELAY=https://relay.example platform/android/device-tests/matrix.sh internet
#   TN_RELAY=n0 platform/android/device-tests/matrix.sh internet   # n0 public relays, development only
#   COUNTS="2 4" platform/android/device-tests/matrix.sh lan
#
# Internet: put the phones on mobile data (or another network) first;
# TN_RELAY must be reachable by all. Relay certificates from a private CA
# are not supported by the sample app yet: use a relay with a public certificate.
source "$(dirname "$0")/lib.sh"
mode=${1:-lan}
COUNTS=${COUNTS:-2 4 8}
MOVES=${MOVES:-16}
mapfile -t phones < <(tn_devices)
(( ${#phones[@]} > 0 )) || { echo "no devices attached (adb devices)"; exit 2; }
say "phones: ${phones[*]}"
[ "${TN_SKIP_BUILD:-0}" = 1 ] || tn_build || { echo "build failed"; exit 2; }
for p in "${phones[@]}"; do tn_install "$p" || { echo "install failed on $p"; exit 2; }; done

case $mode in
  lan) TN_APP_ARGS=""; TN_PEER_ARGS="" ;;
  internet)
    [ -n "${TN_RELAY:-}" ] || { echo "set TN_RELAY"; exit 2; }
    TN_APP_ARGS="--es tn_relays $TN_RELAY"
    if [ "$TN_RELAY" = n0 ]; then TN_PEER_ARGS="--relay n0"; else TN_PEER_ARGS="--relay $TN_RELAY"; fi ;;
  *) echo "mode: lan or internet"; exit 2 ;;
esac
export TN_APP_ARGS TN_PEER_ARGS

for n in $COUNTS; do
  # The players: as many phones as fit, then desktop peers.
  players=()
  for ((i = 0; i < n && i < ${#phones[@]}; i++)); do players+=("${phones[$i]}"); done
  for ((i = ${#players[@]}; i < n; i++)); do players+=("peer:$i"); done
  say "$mode n=$n: ${#phones[@]} phone(s) available, $(printf '%s\n' "${players[@]}" | grep -vc '^peer:') phone(s) and $(printf '%s\n' "${players[@]}" | grep -c '^peer:') desktop peer(s)"
  if tn_game "$n" "$MOVES" "${players[@]}"; then pass "$mode n=$n phone host"; else fail "$mode n=$n phone host"; fi
  # Desktop host: move a desktop peer to the front, or add one if all are phones.
  if printf '%s\n' "${players[@]}" | grep -q '^peer:'; then
    rest=(); host=""
    for w in "${players[@]}"; do if [ -z "$host" ] && [[ $w == peer:* ]]; then host=$w; else rest+=("$w"); fi; done
    if tn_game "$n" "$MOVES" "$host" "${rest[@]}"; then pass "$mode n=$n desktop host"; else fail "$mode n=$n desktop host"; fi
  else
    if tn_game "$n" "$MOVES" peer:9 "${players[@]:1}"; then pass "$mode n=$n desktop host"; else fail "$mode n=$n desktop host"; fi
  fi
done
summary
