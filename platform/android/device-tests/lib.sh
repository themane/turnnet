#!/usr/bin/env bash
# Helpers for the Android device tests (Phase 5-6 plan M22/M23, Spec §58).
#
# Phones (or tablets, or emulators) run the sample app (dev.turnnet.sample);
# desktop players are `turnnet-peer` processes on this machine. Both play the
# same counter game and print the same lines (peer/src/main.rs): the phones
# to logcat (tag TurnNetPeer), the desktop peers to a log file.
#
# Needs: adb with the phones attached (USB or `adb pair`/`adb connect`), all
# on one Wi-Fi with this machine for LAN tests.

set -u
TN_DT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TN_ROOT=$(cd "$TN_DT_DIR/../../.." && pwd)
ADB=${ADB:-adb}
PKG=dev.turnnet.sample
APK=${TN_APK:-$TN_ROOT/platform/android/sample/build/outputs/apk/debug/turnnet-sample-debug.apk}
PEER=${TN_PEER:-$TN_ROOT/target/release/turnnet-peer}
TN_OUT=${TN_OUT:-$(mktemp -d /tmp/tn-devtest.XXXXXX)}
TN_PASS=0
TN_FAIL=0

say() { echo "[$(date +%H:%M:%S)] $*"; }
pass() { TN_PASS=$((TN_PASS + 1)); say "PASS $*"; }
fail() { TN_FAIL=$((TN_FAIL + 1)); say "FAIL $*"; }
summary() { say "passed $TN_PASS, failed $TN_FAIL (logs in $TN_OUT)"; [ "$TN_FAIL" -eq 0 ]; }

# Serial numbers of the attached devices, one per line.
tn_devices() { "$ADB" devices | awk 'NR > 1 && $2 == "device" { print $1 }'; }

# Builds the sample APK (release Rust library) and turnnet-peer.
tn_build() {
  (cd "$TN_ROOT/platform" && ./gradlew -q :turnnet-sample:assembleDebug) || return 1
  (cd "$TN_ROOT" && cargo build -q --release -p turnnet-peer) || return 1
}

# Installs the APK on a device and grants its runtime permissions.
tn_install() { # serial
  "$ADB" -s "$1" install -r -g "$APK" >/dev/null || return 1
  "$ADB" -s "$1" shell pm grant "$PKG" android.permission.ACCESS_LOCAL_NETWORK 2>/dev/null || true
}

# Starts a game role on a device: tn_app_start SERIAL ROLE [extra am args...]
# e.g. tn_app_start "$s" host --ei tn_players 4 --el tn_moves 12
tn_app_start() { # serial role args...
  local s=$1 role=$2; shift 2
  "$ADB" -s "$s" shell am force-stop "$PKG"
  "$ADB" -s "$s" logcat -c
  "$ADB" -s "$s" shell am start -W -n "$PKG/.MainActivity" --es tn_role "$role" "$@" >/dev/null
}

# The sample's TurnNetPeer lines on a device so far.
tn_app_log() { # serial
  "$ADB" -s "$1" logcat -d -s TurnNetPeer:I -v raw 2>/dev/null | grep -v '^-----'
}

# Waits up to SECS for a line starting with WORD on a device; prints it.
tn_app_wait() { # serial secs word
  local s=$1 secs=$2 word=$3 t=0 line
  while (( t < secs * 2 )); do
    line=$(tn_app_log "$s" | grep -m1 "^$word") && { echo "$line"; return 0; }
    sleep 0.5; t=$((t + 1))
  done
  return 1
}

# Desktop peer i: tn_peer_start I ARGS... (log in $TN_OUT/peer-I.log)
tn_peer_start() { # i args...
  local i=$1; shift
  "$PEER" "$@" >"$TN_OUT/peer-$i.log" 2>&1 &
  echo $! >"$TN_OUT/peer-$i.pid"
}
tn_peer_wait() { # i secs word
  local i=$1 secs=$2 word=$3 t=0 line
  while (( t < secs * 2 )); do
    line=$(grep -m1 "^$word" "$TN_OUT/peer-$i.log" 2>/dev/null) && { echo "$line"; return 0; }
    sleep 0.5; t=$((t + 1))
  done
  return 1
}
tn_peer_kill() { kill -9 "$(cat "$TN_OUT/peer-$1.pid")" 2>/dev/null; }
tn_peers_stop() { for f in "$TN_OUT"/peer-*.pid; do [ -f "$f" ] && kill "$(cat "$f")" 2>/dev/null; done; true; }

# The DONE hash a player reported (device serial, or "peer:I").
tn_hash_of() { # who
  case $1 in
    peer:*) grep -m1 '^DONE' "$TN_OUT/peer-${1#peer:}.log" | sed 's/.*hash=//' ;;
    *) tn_app_log "$1" | grep -m1 '^DONE' | sed 's/.*hash=//' ;;
  esac
}

# Network and lifecycle actions on a device (Spec §58).
tn_wifi() { "$ADB" -s "$1" shell svc wifi "$2"; }            # enable|disable
tn_data() { "$ADB" -s "$1" shell svc data "$2"; }            # enable|disable
tn_airplane() { "$ADB" -s "$1" shell cmd connectivity airplane-mode "$2"; }  # enable|disable
tn_background() { "$ADB" -s "$1" shell input keyevent KEYCODE_HOME; }
tn_foreground() { "$ADB" -s "$1" shell am start -n "$PKG/.MainActivity" >/dev/null; }
tn_app_kill() { "$ADB" -s "$1" shell am force-stop "$PKG"; }

# A whole game: the first player hosts N players for MOVES, the others join.
# Players: device serials, or "peer:I" for desktop peers. Every one must
# print DONE with the same hash. Extra args go to every player
# (TN_APP_ARGS for phones, TN_PEER_ARGS for desktop peers).
tn_game() { # n moves player...
  local n=$1 moves=$2; shift 2
  local host=$1 invite hash who ok=1
  case $host in
    peer:*) tn_peer_start "${host#peer:}" host --players "$n" --moves "$moves" ${TN_PEER_ARGS:-}
            invite=$(tn_peer_wait "${host#peer:}" 60 INVITE) ;;
    *) tn_app_start "$host" host --ei tn_players "$n" --el tn_moves "$moves" ${TN_APP_ARGS:-}
       invite=$(tn_app_wait "$host" 60 INVITE) ;;
  esac
  invite=${invite#INVITE }
  [ -n "$invite" ] || { fail "no invite from $host"; return 1; }
  for who in "${@:2}"; do
    case $who in
      peer:*) tn_peer_start "${who#peer:}" join --invite "$invite" --moves "$moves" ${TN_PEER_ARGS:-} ;;
      *) tn_app_start "$who" join --es tn_invite "$invite" --el tn_moves "$moves" ${TN_APP_ARGS:-} ;;
    esac
  done
  for who in "$@"; do
    case $who in
      peer:*) tn_peer_wait "${who#peer:}" 240 ENDED >/dev/null || ok=0 ;;
      *) tn_app_wait "$who" 240 ENDED >/dev/null || ok=0 ;;
    esac
  done
  hash=$(tn_hash_of "$host")
  for who in "$@"; do
    [ -n "$hash" ] && [ "$(tn_hash_of "$who")" = "$hash" ] || ok=0
  done
  tn_peers_stop
  (( ok )) && return 0 || return 1
}
