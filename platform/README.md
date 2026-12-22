# TurnNet platform SDKs

Gradle build for the Kotlin side of TurnNet (Phase 5–6 plan P-1):

| Module | What it is |
|---|---|
| `kotlin/` (`turnnet-kotlin`) | The Kotlin facade (`dev.turnnet`) and the bindings UniFFI generates (`dev.turnnet.ffi`) over the Rust crate `bindings/ffi` (`turnnet-ffi`). Plain JVM: desktop Kotlin/Java apps use it on Linux, Windows and macOS (Decisions PLAT-001). Its jar carries the native library of the machine that built it. |
| `android/` (`turnnet-android`) | The Android library (AAR): the native library for `arm64-v8a` and `x86_64`, `minSdk` 26 (plan Q-5), the Android helpers (network, multicast lock, lifecycle, permissions), and the same-room adapters' Android sides (`GmsNearbyApi`, `AndroidAwareApi`, `SameRoom`). |
| `android/sample/` (`turnnet-sample`) | The sample and test app: a diagnostics screen, and an adb automation mode for the device tests. |
| `android/device-tests/` | adb scripts for phones: LAN and Internet matrix, faults, measurements, Nearby spike, same room (see its README). |

The same-room adapters' logic is plain Kotlin in `turnnet-kotlin`
(`dev.turnnet.sameroom`: `NearbyLinks`, `AwareLinks`, `Fallback`), behind small
API interfaces. The JVM tests run whole games through them over fake Nearby and
Wi-Fi Aware networks (`dev.turnnet.testing`).

## Tools (Decisions TOOL-001: the owner installs them)

- Rust stable and `protoc`, as for the Rust workspace.
- A JDK 17 or newer. Android Studio's bundled one works:
  `export JAVA_HOME=/snap/android-studio/current/jbr` (snap install) or
  `export JAVA_HOME=~/android-studio/jbr`.
- For Android only: the Android SDK (`ANDROID_HOME`, or `sdk.dir` in
  `platform/local.properties`) with platform 37 and NDK `30.0.16248370`,
  the Rust targets (`rustup target add aarch64-linux-android x86_64-linux-android`)
  and `cargo install cargo-ndk`.

Gradle itself comes through the wrapper (`./gradlew`); it downloads Gradle and
the approved libraries on the first build.

## Build and test

```bash
cd platform
./gradlew -PjvmOnly :turnnet-kotlin:test            # Kotlin/JVM tests, no Android SDK needed
./gradlew :turnnet-android:assembleDebug            # the AAR (cross-builds the Rust library)
./gradlew :turnnet-android:connectedDebugAndroidTest # instrumented tests on a running emulator or phone
```

`-PnativeProfile=release` builds the desktop library in release mode (for a
jar to ship); the Android library is built in release mode unless
`-PnativeProfile=debug`.
