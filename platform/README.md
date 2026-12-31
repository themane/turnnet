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

## Use it in a game (Decisions PKG-001 to PKG-003)

A game in its own project gets the SDK from Maven local. Publish it from
here, and again after every TurnNet change:

```bash
cd platform
./gradlew publishToMavenLocal          # dev.turnnet:turnnet-kotlin and turnnet-android, 0.1.0-SNAPSHOT
./gradlew -PjvmOnly publishToMavenLocal # turnnet-kotlin only, without the Android SDK
```

A publish always builds the native libraries in release mode. The version
is `turnnetVersion` in `gradle.properties`: `0.1.0-SNAPSHOT` until the wire
and hash freeze (Phase 4 Q-5), then `0.1.0`.

In the game's `settings.gradle.kts`:

```kotlin
dependencyResolutionManagement {
    repositories {
        mavenLocal { content { includeGroup("dev.turnnet") } }
        google()
        mavenCentral()
    }
}
```

**Android game** (`app/build.gradle.kts`):

```kotlin
android {
    defaultConfig { minSdk = 26 }   // or higher; ABIs: arm64-v8a, x86_64
    packaging {
        // turnnet-kotlin's jar carries a desktop library for JNA; drop it from the APK.
        resources.excludes += listOf("linux-*/**", "darwin-*/**", "win32-*/**")
    }
}
dependencies {
    implementation("dev.turnnet:turnnet-android:0.1.0-SNAPSHOT")
}
```

The library's manifest already asks for `INTERNET`, `ACCESS_NETWORK_STATE`,
`CHANGE_WIFI_MULTICAST_STATE` and `ACCESS_LOCAL_NETWORK`. Same room needs
the game to declare more: copy them from the sample app's manifest, with
their `neverForLocation` flags (Nearby finds nobody without them). Release
builds may shrink with R8 (`isMinifyEnabled = true`): the AAR brings the
rules that keep JNA and the bindings. Without those rules a shrunk app fails
at its first TurnNet call (`UnsatisfiedLinkError` in `com.sun.jna.Pointer`).

**Desktop JVM game:** `implementation("dev.turnnet:turnnet-kotlin:0.1.0-SNAPSHOT")`.
The jar carries the native library of the machine that published it only.
For Windows or macOS, publish on that machine. On JDK 24 and newer, run with
`--enable-native-access=ALL-UNNAMED` to silence JNA's warning.

**The proof:** `consumer-check/` is a separate Gradle build that sees TurnNet
only through Maven local.

```bash
platform/consumer-check/check.sh                 # publish, desktop game, Android release APK with R8
TN_JVM_ONLY=1 platform/consumer-check/check.sh   # publish and the desktop game only
```

It publishes, then a desktop app plays a two-runtime Local LAN game over
loopback. Then the Android app builds as a release with R8, and the script
checks that the APK holds TurnNet's and JNA's native code for both ABIs and
no desktop libraries. If a phone or emulator is attached (`adb`), that APK
plays the same game on it and logs `TURNNET_CONSUMER OK android`. CI runs it
without a device.
