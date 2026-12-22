#!/usr/bin/env bash
# M25-M26, M28 (Spec §60, §65 "Same Room"): same-room games on the attached
# phones and tablets only (no desktop can take part in the same room), over
# Nearby (TN_ROOM=nearby, default) or Wi-Fi Aware (TN_ROOM=aware). The game
# has as many players as there are devices (2 up to 8).
#
#   platform/android/device-tests/sameroom.sh                       # every scenario
#   TN_ROOM=aware platform/android/device-tests/sameroom.sh play
#   N=3 platform/android/device-tests/sameroom.sh play host-death  # the first 3 devices
#
# Scenarios:
#   play        the first device hosts; the others join by invite; everyone moves
#   discover    the others join by discovery, with no invite
#   host-death  the host is killed mid-game: the others elect a new host and finish
#   transfer    the host leaves mid-game: authority goes to the next member (§7.7)
#   reconnect   one member's radio is off for 8 s (Wi-Fi and Bluetooth), then back
#   restart     one member is killed and restored from its blob
#   no-router   Wi-Fi off on every device first (Nearby over Bluetooth only);
#               the devices must not need a router or the Internet
#   large       1 MiB states over STREAM payloads
#
# Before: run nearby-spike.sh. If a phone cannot hold (devices - 1)
# connections, report that first (plan §6).
source "$(dirname "$0")/lib.sh"
ROOM=${TN_ROOM:-nearby}
MOVES=${MOVES:-24}
TN_MOVE_DELAY=${TN_MOVE_DELAY:-700}
mapfile -t all < <(tn_devices)
N=${N:-${#all[@]}}
(( N >= 2 && N <= 8 && N <= ${#all[@]} )) || { echo "needs 2 to 8 devices (attached: ${#all[@]}, N=$N)"; exit 2; }
dev=("${all[@]:0:$N}")
[ "${TN_SKIP_BUILD:-0}" = 1 ] || tn_build || exit 2
for p in "${dev[@]}"; do tn_install "$p" || exit 2; done
scenarios=${*:-play discover host-death transfer reconnect restart large no-router}
common=(--es tn_room "$ROOM" --el tn_moves "$MOVES" --el tn_move_delay "$TN_MOVE_DELAY" --el tn_remove_after 30000 --el tn_timeout 600000)

start_game() { # extra args for every device...
  local inv p
  tn_app_start "${dev[0]}" host --ei tn_players "$N" "${common[@]}" "$@"
  inv=$(tn_app_wait "${dev[0]}" 60 INVITE) || { fail "no invite"; return 1; }
  for p in "${dev[@]:1}"; do tn_app_start "$p" join --es tn_invite "${inv#INVITE }" "${common[@]}" "$@"; done
}

all_end_same() { # devices...
  local h="" x p ok=1
  for p in "$@"; do
    tn_app_wait "$p" 900 ENDED >/dev/null || ok=0
    x=$(tn_hash_of "$p"); [ -z "$h" ] && h=$x; [ -n "$x" ] && [ "$x" = "$h" ] || ok=0
  done
  (( ok ))
}

for sc in $scenarios; do
  say "scenario $sc ($ROOM, $N devices)"
  case $sc in
    play) start_game && all_end_same "${dev[@]}" && pass play || fail play ;;
    discover)
      tn_app_start "${dev[0]}" host --ei tn_players "$N" "${common[@]}"
      tn_app_wait "${dev[0]}" 60 INVITE >/dev/null
      for p in "${dev[@]:1}"; do tn_app_start "$p" discover "${common[@]}"; done
      all_end_same "${dev[@]}" && pass discover || fail discover ;;
    host-death)
      (( N >= 3 )) || { say "skip host-death: needs 3 devices (2: the survivor cannot elect, HM-011)"; continue; }
      start_game; tn_app_wait "${dev[0]}" 120 READY >/dev/null; sleep 6
      tn_app_kill "${dev[0]}"
      ok=1; for p in "${dev[@]:1}"; do tn_app_wait "$p" 120 HOST_CHANGED >/dev/null || ok=0; done
      (( ok )) && all_end_same "${dev[@]:1}" && pass host-death || fail host-death ;;
    transfer)
      # The host leaves on its own: the sample's Stop is a crash, so this
      # uses the app's Leave through am (tn_role=leave on the running app).
      start_game; tn_app_wait "${dev[0]}" 120 READY >/dev/null; sleep 6
      "$ADB" -s "${dev[0]}" shell am start -n "$PKG/.MainActivity" --es tn_role leave >/dev/null
      ok=1; for p in "${dev[@]:1}"; do tn_app_wait "$p" 120 HOST_CHANGED >/dev/null || ok=0; done
      (( N == 2 )) && { tn_app_wait "${dev[1]}" 60 ENDED >/dev/null && pass "transfer (2 players: the last one ends)" || fail transfer; continue; }
      (( ok )) && all_end_same "${dev[@]:1}" && pass transfer || fail transfer ;;
    reconnect)
      start_game; tn_app_wait "${dev[1]}" 120 READY >/dev/null; sleep 6
      p=${dev[$((N - 1))]}
      tn_wifi "$p" disable; "$ADB" -s "$p" shell cmd bluetooth_manager disable >/dev/null 2>&1
      sleep 8
      tn_wifi "$p" enable; "$ADB" -s "$p" shell cmd bluetooth_manager enable >/dev/null 2>&1
      all_end_same "${dev[@]}" && pass reconnect || fail reconnect ;;
    restart)
      start_game; p=${dev[$((N - 1))]}; tn_app_wait "$p" 120 READY >/dev/null; sleep 6
      tn_app_kill "$p"; sleep 3
      tn_app_start "$p" restore "${common[@]}"
      all_end_same "${dev[@]}" && pass restart || fail restart ;;
    large) start_game --ei tn_pad 1048576 && all_end_same "${dev[@]}" && pass large || fail large ;;
    no-router)
      [ "$ROOM" = nearby ] || { say "skip no-router: Wi-Fi Aware needs Wi-Fi on (it needs no router)"; continue; }
      for p in "${dev[@]}"; do tn_wifi "$p" disable; tn_data "$p" disable; done
      start_game && all_end_same "${dev[@]}" && pass no-router || fail no-router
      for p in "${dev[@]}"; do tn_wifi "$p" enable; tn_data "$p" enable; done ;;
    *) say "unknown scenario $sc" ;;
  esac
done
summary
