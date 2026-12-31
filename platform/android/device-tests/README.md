# Android device tests (Phase 5–6 plan M22–M23, Spec §58)

Scripts that run TurnNet games on Android phones and tablets through `adb`.
The phones run the sample app (`dev.turnnet.sample`); desktop players are
`turnnet-peer` processes on this machine. Both play the same counter game,
under the same app id and rules, and print the same lines (peer/src/main.rs).
A phone's lines go to logcat with the tag `TurnNetPeer`.

**Status:** written and checked on the `x86_64` emulator (a desktop host and
the emulator joining, `tn_game`). **Not yet run on phones:** no phone was
reachable during M22–M23. Run them and report the results; the checklist
below lists what each run must show.

## Setup (once)

1. Tools: the platform build tools (`platform/README.md`) and `adb`
   (`~/Android/Sdk/platform-tools`, on your `PATH`).
2. On each phone: Developer options → USB debugging (or Wireless debugging,
   then `adb pair` and `adb connect`). `adb devices` must list every phone.
3. For LAN tests: the phones and this machine on the same Wi-Fi. A guest or
   "isolated" Wi-Fi blocks phone-to-phone traffic (TurnNet then reports
   `LAN_ISOLATION`).
4. For Internet tests: a relay reachable by all, given as `TN_RELAY` (a URL
   with a public certificate), or `TN_RELAY=n0` for n0's public relays,
   **development only** (NET-009). Put the phones on mobile data, or on a
   different network than this machine.

The scripts build the APK and `turnnet-peer` themselves (`TN_SKIP_BUILD=1`
to skip) and install the APK with its permissions granted. Logs go to a
temporary folder printed at the end.

## Runs

```bash
platform/android/device-tests/matrix.sh lan                     # 2, 4, 8 players on one Wi-Fi
TN_RELAY=n0 platform/android/device-tests/matrix.sh internet    # 2, 4, 8 over the Internet
platform/android/device-tests/faults.sh                         # faults, 4 players
N=8 platform/android/device-tests/faults.sh                     # faults, 8 players
TN_RELAY=n0 platform/android/device-tests/faults.sh wifi-data   # Wi-Fi <-> mobile data
N=8 SECS=600 platform/android/device-tests/measure.sh           # idle data, battery, CPU, memory
```

`matrix.sh` uses every attached phone, up to the player count, and fills the
rest with desktop peers. Each count runs twice: a phone hosts, then a desktop
peer hosts. Every player must end with `DONE` and the same commit hash.

## Checklist (what each run must show)

| Run | Pass when |
|---|---|
| `matrix.sh lan` | `PASS` for every count and both hosts. A phone hosts and a desktop peer joins, and the other way round (the M22 exit check). With 2+ phones, phone↔phone links are direct (`LINKS direct=…`, never `relayed`). |
| `matrix.sh internet` | `PASS` for every count and both hosts, with the phones on mobile data. Note the paths: `direct` after hole punching, or `relayed`. |
| `faults.sh airplane` | Airplane mode on for 5 s: the phone gets back (`RECONNECTED`, or its links survived) and the game ends with the same hash. |
| `faults.sh background` | 10 s in the background: the game goes on and ends with the same hash. If the phone maker's battery saver kills the app, note the model: it is reported, not worked around (plan §6). |
| `faults.sh kill` | The app is killed, then restored from its blob (`RESTORED`), and plays to the end under the same identity. |
| `faults.sh phone-host-death` | The phone hosts and is killed: the desktop peers elect a new host (`HOST_CHANGED`) and finish. |
| `faults.sh desktop-host-death` | A desktop host is killed: the phone sees `HOST_CHANGED` and finishes with the others. |
| `faults.sh wifi-data` | Internet profile: the phone moves from Wi-Fi to mobile data and back mid-game. Its route changes (`ROUTE_CHANGED`), nobody is removed, and the game ends with the same hash. |
| Android 17 permission | On a phone with Android 17 (API 37): revoke the permission (`adb shell pm revoke dev.turnnet.sample android.permission.ACCESS_LOCAL_NETWORK`) and run `matrix.sh lan` with `COUNTS=2`. Note whether LAN play is blocked. The emulator did not block it (M22). |
| Discovery | In the app: one phone hosts; on a second phone, LAN discovery finds the game. Not scripted yet. |
| Desktop on Windows/macOS | A `turnnet-peer` built on the Windows machine or the Mac joins a phone-hosted LAN game: `turnnet-peer join --invite <hex from the phone's log> --moves 16`. |
| `measure.sh` | Record idle data per minute, the battery estimate, CPU and memory at 8 players (Spec §61). |

Not covered by these scripts: iOS (later), phones without Google Play
services (not needed until Nearby, M25), and battery savers of every maker.

## Same room (M25–M28)

Same room needs a phone (or tablet) per player: no desktop takes part.
Nearby needs Google Play services; Wi-Fi Aware needs a phone with Wi-Fi
Aware and Android 10 or newer. The scripts grant the permissions.

```bash
platform/android/device-tests/nearby-spike.sh                   # first: raw Nearby limits
platform/android/device-tests/sameroom.sh                       # Nearby, every scenario, all devices
TN_ROOM=aware platform/android/device-tests/sameroom.sh         # Wi-Fi Aware
N=3 platform/android/device-tests/sameroom.sh host-death        # the first 3 devices only
```

**The spike without a computer.** Install the sample app on every phone, allow
its permissions, turn Bluetooth and Wi-Fi on, and tap **Nearby spike (2 min)**
on all of them within a few seconds. Keep the app open. When `SPIKE_DONE`
appears, tap **Copy log** and send each phone's text. `SPIKE_BLOCKED` says
what to fix first (permissions, Bluetooth, location on Android 12 and older).

| Run | Pass when |
|---|---|
| `nearby-spike.sh` | Every phone's `SPIKE_DONE` shows `max` = phones − 1 and `out_of_order=0`. Send the `SPIKE_*` lines of every phone to the owner, with the models and Android versions. If a phone cannot hold phones − 1 connections, same-room games of that size are not trusted until the owner decides (plan §6). |
| `sameroom.sh play` | Every device ends with the same hash. |
| `sameroom.sh discover` | Joins work with no invite (Nearby discovery). |
| `sameroom.sh host-death` | (3+ devices) the others elect a new host and finish. |
| `sameroom.sh transfer` | The host leaves; the next member takes over; the others finish. |
| `sameroom.sh reconnect` | A device with Wi-Fi and Bluetooth off for 8 s rejoins the mesh and finishes. |
| `sameroom.sh restart` | A killed device comes back from its blob and finishes. |
| `sameroom.sh large` | 1 MiB states arrive (STREAM payloads). |
| `sameroom.sh no-router` | Nearby with Wi-Fi and mobile data off on every device: the game still runs (Bluetooth only). |
| `TN_ROOM=aware sameroom.sh ...` | The same over Wi-Fi Aware. On a phone without Aware, the app logs `FAIL same room unavailable: …` with the reason at once, and never hangs (ROOM-005). |
| Fallback | On a phone without Play services (or with Nearby permissions denied), `SameRoom.choose()` picks Wi-Fi Aware. |
