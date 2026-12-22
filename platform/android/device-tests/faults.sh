#!/usr/bin/env bash
# M23 (Spec §58): network and lifecycle faults on phones, in a running game.
# Needs at least one phone; the other players are desktop peers here. Each
# scenario plays a slow game (TN_MOVE_DELAY ms per move) and acts on PHONE
# (the first attached device) in the middle of it. Every player must still
# finish with the same hash.
#
#   platform/android/device-tests/faults.sh                 # all scenarios, 4 players
#   N=8 platform/android/device-tests/faults.sh wifi-data background
#
# Scenarios:
#   wifi-data   the phone moves from Wi-Fi to mobile data and back (Internet
#               profile, TN_RELAY needed): its route changes, nobody leaves
#   airplane    airplane mode for 5 s (LAN): the phone reconnects
#   background  the app goes to the background for 10 s and comes back
#   kill        the app is killed (force-stop) and restored from its blob
#   phone-host-death  the phone hosts and is killed: the desktop peers elect a new host
#   desktop-host-death  a desktop peer hosts and is killed: the phone stays in a migrated game
source "$(dirname "$0")/lib.sh"
N=${N:-4}
MOVES=${MOVES:-40}
TN_MOVE_DELAY=${TN_MOVE_DELAY:-1000}
mapfile -t phones < <(tn_devices)
(( ${#phones[@]} > 0 )) || { echo "no devices attached"; exit 2; }
PHONE=${phones[0]}
[ "${TN_SKIP_BUILD:-0}" = 1 ] || tn_build || exit 2
tn_install "$PHONE" || exit 2
scenarios=${*:-airplane background kill phone-host-death desktop-host-death}

# Starts a slow game with PHONE as member (or host with $1 = phone), N-1 desktop peers.
slow_game() { # phone|desktop extra-app-args extra-peer-args
  local who=$1 app=$2 peer=$3 inv i
  if [ "$who" = phone ]; then
    tn_app_start "$PHONE" host --ei tn_players "$N" --el tn_moves "$MOVES" --el tn_move_delay "$TN_MOVE_DELAY" --el tn_remove_after 30000 $app
    inv=$(tn_app_wait "$PHONE" 60 INVITE) || return 1
    for ((i = 1; i < N; i++)); do tn_peer_start "$i" join --invite "${inv#INVITE }" --moves "$MOVES" --move-delay "$TN_MOVE_DELAY" --remove-after 30 $peer; done
  else
    tn_peer_start 1 host --players "$N" --moves "$MOVES" --move-delay "$TN_MOVE_DELAY" --remove-after 30 --timeout 600 $peer
    inv=$(tn_peer_wait 1 60 INVITE) || return 1
    tn_app_start "$PHONE" join --es tn_invite "${inv#INVITE }" --el tn_moves "$MOVES" --el tn_move_delay "$TN_MOVE_DELAY" --el tn_remove_after 30000 $app
    for ((i = 2; i < N; i++)); do tn_peer_start "$i" join --invite "${inv#INVITE }" --moves "$MOVES" --move-delay "$TN_MOVE_DELAY" --remove-after 30 $peer; done
  fi
}

# Every running player ends with the same hash.
same_end() { # desktop-peer-indices...
  local h i ok=1
  tn_app_wait "$PHONE" 900 ENDED >/dev/null || ok=0
  h=$(tn_hash_of "$PHONE")
  for i in "$@"; do tn_peer_wait "$i" 900 ENDED >/dev/null || ok=0; [ "$(tn_hash_of "peer:$i")" = "$h" ] || ok=0; done
  tn_peers_stop
  [ -n "$h" ] && (( ok ))
}

others() { seq "$1" $((N - 1)); }

for sc in $scenarios; do
  say "scenario $sc (N=$N)"
  case $sc in
    airplane)
      slow_game desktop "" ""; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 5
      tn_airplane "$PHONE" enable; sleep 5; tn_airplane "$PHONE" disable
      tn_app_wait "$PHONE" 120 RECONNECTED >/dev/null || say "(no RECONNECTED line: the links may have survived)"
      same_end $(others 1) && pass airplane || fail airplane ;;
    background)
      slow_game desktop "" ""; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 5
      tn_background "$PHONE"; sleep 10; tn_foreground "$PHONE"
      same_end $(others 1) && pass background || fail background ;;
    kill)
      slow_game desktop "" ""; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 8
      tn_app_kill "$PHONE"; sleep 3
      tn_app_start "$PHONE" restore --el tn_moves "$MOVES" --el tn_move_delay "$TN_MOVE_DELAY"
      tn_app_wait "$PHONE" 120 RESTORED >/dev/null || say "(no RESTORED line)"
      same_end $(others 1) && pass kill || fail kill ;;
    phone-host-death)
      slow_game phone "" ""; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 8
      tn_app_kill "$PHONE"
      ok=1; for i in $(others 1); do tn_peer_wait "$i" 120 HOST_CHANGED >/dev/null || ok=0; done
      h=""; for i in $(others 1); do tn_peer_wait "$i" 900 ENDED >/dev/null || ok=0; x=$(tn_hash_of "peer:$i"); [ -z "$h" ] && h=$x; [ "$x" = "$h" ] || ok=0; done
      tn_peers_stop; (( ok )) && pass phone-host-death || fail phone-host-death ;;
    desktop-host-death)
      slow_game desktop "" ""; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 8
      tn_peer_kill 1
      tn_app_wait "$PHONE" 120 HOST_CHANGED >/dev/null || { fail "desktop-host-death: no HOST_CHANGED"; tn_peers_stop; continue; }
      same_end $(others 2) && pass desktop-host-death || fail desktop-host-death ;;
    wifi-data)
      [ -n "${TN_RELAY:-}" ] || { say "skip wifi-data: set TN_RELAY"; continue; }
      slow_game desktop "--es tn_relays $TN_RELAY" "--relay $TN_RELAY"; tn_app_wait "$PHONE" 120 READY >/dev/null; sleep 5
      tn_wifi "$PHONE" disable; sleep 15; tn_wifi "$PHONE" enable
      tn_app_wait "$PHONE" 60 ROUTE_CHANGED >/dev/null || say "(no ROUTE_CHANGED line)"
      same_end $(others 1) && pass wifi-data || fail wifi-data ;;
    *) say "unknown scenario $sc" ;;
  esac
done
summary
