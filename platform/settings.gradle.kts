// TurnNet platform SDKs (Phase 5–6 plan P-1): the plain-JVM Kotlin facade
// and the Android library. The Rust side lives in ../bindings/ffi.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
    plugins {
        kotlin("jvm") version "2.4.21"
        id("com.android.library") version "9.5.1"
        id("com.android.application") version "9.5.1"
    }
}

dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "turnnet-platform"

include(":turnnet-kotlin")
project(":turnnet-kotlin").projectDir = file("kotlin")

// The Android modules need the Android SDK (ANDROID_HOME or local.properties).
// `-PjvmOnly` builds and tests the Kotlin/JVM module alone.
if (!providers.gradleProperty("jvmOnly").isPresent) {
    include(":turnnet-android")
    project(":turnnet-android").projectDir = file("android")
    include(":turnnet-sample")
    project(":turnnet-sample").projectDir = file("android/sample")
}
