#!/bin/sh
# Proves the SDK packaging the way a game project uses it (platform/README.md,
# "Use it in a game"):
#  1. publish turnnet-kotlin and turnnet-android to Maven local;
#  2. a desktop JVM app on the published jar plays a short game;
#  3. an Android app on the published AAR builds as a release with R8, and
#     its APK carries TurnNet's and JNA's native code for both ABIs, one JNA
#     and no desktop libraries;
#  4. with a device or emulator attached (adb), that APK runs the same game
#     on it and logs TURNNET_CONSUMER OK.
# `-PjvmOnly` style: TN_JVM_ONLY=1 runs steps 1-2 only (no Android SDK).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
platform=$(dirname "$here")
gradlew="$platform/gradlew"
fail() { echo "consumer-check: FAIL $*" >&2; exit 1; }

if [ -z "${ANDROID_HOME:-}" ] && [ -f "$platform/local.properties" ]; then
  ANDROID_HOME=$(sed -n 's/^sdk\.dir=//p' "$platform/local.properties")
  export ANDROID_HOME
fi
jvm=""
[ "${TN_JVM_ONLY:-}" = 1 ] && jvm="-PjvmOnly"

echo "== publish to Maven local"
"$gradlew" -p "$platform" --console=plain -q $jvm publishToMavenLocal

echo "== desktop app on dev.turnnet:turnnet-kotlin"
out=$("$gradlew" -p "$here" --console=plain -q $jvm --refresh-dependencies :desktop:run) || { echo "$out"; fail "desktop run"; }
echo "$out"
echo "$out" | grep -q "^TURNNET_CONSUMER OK desktop" || fail "desktop check"

[ -n "$jvm" ] && { echo "consumer-check: ok (desktop only)"; exit 0; }

echo "== Android app on dev.turnnet:turnnet-android, release with R8"
"$gradlew" -p "$here" --console=plain -q --refresh-dependencies :android-app:assembleRelease
apk="$here/android-app/build/outputs/apk/release/android-app-release.apk"
[ -f "$apk" ] || fail "no release APK"
list=$(unzip -l "$apk")
for abi in arm64-v8a x86_64; do
  for lib in libturnnet_ffi.so libjnidispatch.so; do
    echo "$list" | grep -q "lib/$abi/$lib" || fail "APK lacks lib/$abi/$lib"
  done
done
if echo "$list" | grep -qE " (linux|darwin|win32)-[^/]*/"; then fail "APK carries desktop libraries"; fi
echo "  APK: TurnNet and JNA for arm64-v8a and x86_64, no desktop libraries"

if ! command -v adb >/dev/null 2>&1 || [ -z "$(adb devices | sed -n '2,$p' | grep -w device)" ]; then
  echo "consumer-check: ok (no device attached: the release APK was not run)"
  exit 0
fi
echo "== run the release APK on $(adb get-serialno)"
adb install -r -t "$apk" >/dev/null
adb logcat -c
adb shell am start -W -n dev.turnnet.consumer/.MainActivity >/dev/null
i=0
while [ $i -lt 60 ]; do
  log=$(adb logcat -d -s TurnNetConsumer:I AndroidRuntime:E)
  if echo "$log" | grep -q "TURNNET_CONSUMER OK android"; then
    echo "$log" | grep TurnNetConsumer | sed 's/^/  /'
    adb shell am force-stop dev.turnnet.consumer
    echo "consumer-check: ok"
    exit 0
  fi
  if echo "$log" | grep -qE "TURNNET_CONSUMER FAIL|FATAL EXCEPTION"; then
    echo "$log"
    fail "android run"
  fi
  i=$((i + 1)); sleep 1
done
adb logcat -d | tail -40
fail "android run: no result within 60 s"
