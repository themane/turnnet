// A separate Gradle build that uses TurnNet the way a game project does: only
// through the published coordinates in Maven local, never through
// platform/'s projects. Run it with consumer-check/check.sh.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
    plugins {
        kotlin("jvm") version "2.4.21"
        id("com.android.application") version "9.5.1"
    }
}

dependencyResolutionManagement {
    repositories {
        mavenLocal {
            content { includeGroup("dev.turnnet") }
        }
        google()
        mavenCentral()
    }
}

rootProject.name = "turnnet-consumer-check"

include(":desktop")
// `-PjvmOnly`: the desktop check alone, with no Android SDK.
if (!providers.gradleProperty("jvmOnly").isPresent) {
    include(":android-app")
}
